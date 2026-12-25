param(
    [Parameter(Mandatory = $true)]
    [string[]]$Files,
    [int]$MaxExeMalicious = 2,
    [int]$MaxMsiMalicious = 2,
    [int]$MaxSetupMalicious = 6,
    [int]$PollIntervalSec = 20,
    [int]$TimeoutSec = 360,
    [string[]]$BlockedVendors = @("Microsoft"),
    [string]$ApiBaseUrl = "https://www.virustotal.com/api/v3",
    [int]$RateLimitSec = 16
)

$ErrorActionPreference = 'Stop'

$apiKey = $env:VT_API_KEY
if ([string]::IsNullOrWhiteSpace($apiKey)) {
    Write-Host "VT_API_KEY is not set (e.g. fork PR) — skipping VirusTotal scan."
    exit 0
}
$apiKey = $apiKey.Trim()

$apiBase = $ApiBaseUrl.TrimEnd('/')
$headers = @{ "x-apikey" = $apiKey }
$script:LastRequestAt = [DateTime]::MinValue

$blockedVendorList = @()
$blockedVendorSet = @()
foreach ($rawVendor in $BlockedVendors) {
    if ([string]::IsNullOrWhiteSpace($rawVendor)) { continue }
    foreach ($part in ($rawVendor -split ',')) {
        $v = $part.Trim()
        if ([string]::IsNullOrWhiteSpace($v)) { continue }
        $vLower = $v.ToLowerInvariant()
        if ($blockedVendorSet -notcontains $vLower) {
            $blockedVendorSet += $vLower
            $blockedVendorList += $v
        }
    }
}

function Wait-VtRateLimit {
    # Free public API allows 4 requests / minute (1 request every 15s -> use 16s for safety)
    if ($RateLimitSec -le 0) {
        $script:LastRequestAt = [DateTime]::UtcNow
        return
    }
    $elapsed = ([DateTime]::UtcNow - $script:LastRequestAt).TotalSeconds
    if ($elapsed -lt $RateLimitSec) {
        $sleepSec = [math]::Ceiling($RateLimitSec - $elapsed)
        if ($sleepSec -gt 0) {
            Start-Sleep -Seconds $sleepSec
        }
    }
    $script:LastRequestAt = [DateTime]::UtcNow
}

function Invoke-VtGet([string]$Uri) {
    for ($attempt = 1; $attempt -le 4; $attempt++) {
        Wait-VtRateLimit
        try {
            return Invoke-RestMethod -Method Get -Uri $Uri -Headers $headers -TimeoutSec 60
        } catch {
            $status = $null
            if ($_.Exception.Response) {
                $status = [int]$_.Exception.Response.StatusCode
            }
            if ($status -eq 404) {
                return $null
            }
            if ($status -eq 429 -or $status -ge 500) {
                Write-Host "  VT HTTP $status — backing off 30s (attempt $attempt/4)..."
                Start-Sleep -Seconds 30
                continue
            }
            throw
        }
    }
    throw "VirusTotal GET failed after retries: $Uri"
}

function Invoke-VtUpload([string]$FilePath) {
    $fileSize = (Get-Item $FilePath).Length
    if ($fileSize -gt 32MB) {
        throw "File exceeds 32 MB public VT direct upload limit: $FilePath ($fileSize bytes)"
    }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        Wait-VtRateLimit
        Add-Type -AssemblyName System.Net.Http
        $client = [System.Net.Http.HttpClient]::new()
        $client.Timeout = [TimeSpan]::FromSeconds(180)
        $client.DefaultRequestHeaders.Add("x-apikey", $apiKey)
        $content = [System.Net.Http.MultipartFormDataContent]::new()
        $stream = [System.IO.File]::OpenRead($FilePath)
        try {
            $fileContent = [System.Net.Http.StreamContent]::new($stream)
            $fileContent.Headers.ContentType = [System.Net.Http.Headers.MediaTypeHeaderValue]::Parse("application/octet-stream")
            $content.Add($fileContent, "file", [System.IO.Path]::GetFileName($FilePath))
            $resp = $client.PostAsync("$apiBase/files", $content).GetAwaiter().GetResult()
            $code = [int]$resp.StatusCode
            $body = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
            if ($code -eq 429 -or $code -ge 500) {
                Write-Host "  VT upload HTTP $code — backing off 30s (attempt $attempt/3)..."
                Start-Sleep -Seconds 30
                continue
            }
            if ($code -lt 200 -or $code -ge 300) {
                throw "VirusTotal upload failed with HTTP ${code}: $body"
            }
            $json = $body | ConvertFrom-Json
            return $json.data.id
        } finally {
            $stream.Dispose()
            $content.Dispose()
            $client.Dispose()
        }
    }
    throw "VirusTotal upload failed after retries: $FilePath"
}

function Get-GateLimit([string]$FileName) {
    if ($FileName -like "*Setup*.exe") { return $MaxSetupMalicious }
    if ($FileName -like "*.msi") { return $MaxMsiMalicious }
    return $MaxExeMalicious
}

function Get-VtDetections($ResultsObj) {
    $detections = @()
    if ($null -eq $ResultsObj) {
        return $detections
    }
    foreach ($prop in $ResultsObj.PSObject.Properties) {
        $val = $prop.Value
        if ($null -eq $val) { continue }
        $category = [string]$val.category
        if ($category -in @("malicious", "suspicious")) {
            $vendor = if (-not [string]::IsNullOrWhiteSpace([string]$val.engine_name)) {
                [string]$val.engine_name
            } else {
                [string]$prop.Name
            }
            $result = if (-not [string]::IsNullOrWhiteSpace([string]$val.result)) {
                [string]$val.result
            } else {
                $category
            }
            $label = if ($category -eq "suspicious") {
                "${vendor}: ${result} [suspicious]"
            } else {
                "${vendor}: ${result}"
            }
            $detections += [PSCustomObject]@{
                Key      = [string]$prop.Name
                Vendor   = $vendor
                Category = $category
                Result   = $result
                Label    = $label
            }
        }
    }
    return @($detections | Sort-Object @{ Expression = { if ($_.Category -eq "malicious") { 0 } else { 1 } } }, Vendor)
}

function Get-VendorStatus($ResultsObj, [string]$VendorName) {
    if ($null -eq $ResultsObj) {
        return "not reported"
    }
    foreach ($prop in $ResultsObj.PSObject.Properties) {
        $val = $prop.Value
        if ($null -eq $val) { continue }
        $engineName = [string]$val.engine_name
        if ($prop.Name -ieq $VendorName -or $engineName -ieq $VendorName) {
            $cat = if (-not [string]::IsNullOrWhiteSpace([string]$val.category)) { [string]$val.category } else { "unknown" }
            $res = [string]$val.result
            if (-not [string]::IsNullOrWhiteSpace($res)) {
                return "${cat} (${res})"
            }
            return $cat
        }
    }
    return "not reported"
}

function Format-MarkdownCell([string]$Text) {
    if ([string]::IsNullOrWhiteSpace($Text)) { return "None" }
    return ($Text -replace '\|', '\|' -replace "`r?`n", ' ')
}

# Expand any comma-separated or wildcard paths passed in (supports both -File and &)
$resolvedFiles = @()
$seenPaths = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
foreach ($raw in $Files) {
    if ([string]::IsNullOrWhiteSpace($raw)) { continue }
    foreach ($part in ($raw -split ',')) {
        $pattern = $part.Trim().Trim('"').Trim("'")
        if ([string]::IsNullOrWhiteSpace($pattern)) { continue }
        $matchedItems = @(Get-Item -Path $pattern -ErrorAction SilentlyContinue | Where-Object { -not $_.PSIsContainer })
        if ($matchedItems.Count -gt 0) {
            foreach ($matched in $matchedItems) {
                if ($seenPaths.Add($matched.FullName)) {
                    $resolvedFiles += $matched
                }
            }
        } else {
            throw "File not found for VirusTotal scan: $pattern"
        }
    }
}
if ($resolvedFiles.Count -eq 0) {
    throw "No files resolved for VirusTotal scan."
}

$rows = @()
$failures = @()

foreach ($item in $resolvedFiles) {
    $name = $item.Name
    $sizeMb = [math]::Round($item.Length / 1MB, 2)
    $sha256 = (Get-FileHash -Path $item.FullName -Algorithm SHA256).Hash.ToLower()
    $limit = Get-GateLimit $name
    $vtUrl = "https://www.virustotal.com/gui/file/$sha256"

    Write-Host ">>> Checking VirusTotal for $name (Size: $sizeMb MB / $($item.Length) bytes, SHA-256: $sha256)..."
    $fileObj = Invoke-VtGet "$apiBase/files/$sha256"

    $stats = $null
    $resultsObj = $null

    if ($null -ne $fileObj -and $null -ne $fileObj.data.attributes.last_analysis_stats) {
        $s = $fileObj.data.attributes.last_analysis_stats
        $totalExisting = [int]$s.malicious + [int]$s.suspicious + [int]$s.undetected + [int]$s.harmless
        if ($totalExisting -gt 0) {
            Write-Host "  Already analyzed on VirusTotal ($totalExisting engines)."
            $stats = $s
            $resultsObj = $fileObj.data.attributes.last_analysis_results
        }
    }

    if ($null -eq $stats) {
        Write-Host "  Uploading $name ($sizeMb MB) to VirusTotal..."
        $analysisId = Invoke-VtUpload $item.FullName
        Write-Host "  Uploaded (analysis id: $analysisId). Polling until complete..."
        $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSec)
        while ([DateTime]::UtcNow -lt $deadline) {
            if ($PollIntervalSec -gt 0) {
                Start-Sleep -Seconds $PollIntervalSec
            }
            $analysis = Invoke-VtGet "$apiBase/analyses/$analysisId"
            $st = if ($null -ne $analysis -and $null -ne $analysis.data -and $null -ne $analysis.data.attributes) {
                $analysis.data.attributes.status
            } else {
                $null
            }
            Write-Host "  Status: $st"
            if ($st -eq "completed") {
                $stats = $analysis.data.attributes.stats
                $resultsObj = $analysis.data.attributes.results
                break
            }
        }
        if ($null -eq $stats) {
            throw "Timed out waiting for VirusTotal analysis of $name ($vtUrl)"
        }
    }

    $detections = @(Get-VtDetections $resultsObj)
    $maliciousDetections = @($detections | Where-Object { $_.Category -eq "malicious" })
    $mal = [int]$stats.malicious
    $susp = [int]$stats.suspicious
    $total = $mal + $susp + [int]$stats.undetected + [int]$stats.harmless

    $blockedHits = @($maliciousDetections | Where-Object {
        ($blockedVendorSet -contains $_.Vendor.ToLowerInvariant()) -or
        ($blockedVendorSet -contains $_.Key.ToLowerInvariant())
    })

    $blockedUnverifiable = ($blockedVendorSet.Count -gt 0) -and ($mal -gt 0) -and ($null -eq $resultsObj -or $maliciousDetections.Count -lt $mal)
    $budgetExceeded = ($mal -gt $limit)
    $blockedTriggered = ($blockedHits.Count -gt 0)
    $status = if ($budgetExceeded -or $blockedTriggered -or $blockedUnverifiable) { "FAIL" } else { "PASS" }

    if ($detections.Count -gt 0) {
        $vendorsText = ($detections | ForEach-Object { $_.Label }) -join ", "
    } elseif ($mal -gt 0 -or $susp -gt 0) {
        $vendorsText = "(no per-engine details returned)"
    } else {
        $vendorsText = "None"
    }

    Write-Host "  Result for ${name}: ${mal}/${total} malicious (suspicious: ${susp}, budget <= ${limit}) -> ${status}"
    if ($blockedVendorList.Count -gt 0) {
        $vendorStatuses = @($blockedVendorList | ForEach-Object { "${_} = $(Get-VendorStatus $resultsObj $_)" })
        Write-Host "  Blocked vendor check: $($vendorStatuses -join ', ')"
    }
    if ($detections.Count -gt 0) {
        Write-Host "  Flagged by: $vendorsText"
        foreach ($d in $detections) {
            Write-Host "    - [$($d.Category)] $($d.Vendor): $($d.Result)"
        }
    } elseif ($mal -gt 0 -or $susp -gt 0) {
        Write-Host "  Flagged by: $vendorsText"
    }

    if ($budgetExceeded) {
        $failures += "${name}: ${mal}/${total} malicious > budget <= ${limit} ($vendorsText)"
    }
    if ($blockedTriggered) {
        $blockedText = ($blockedHits | ForEach-Object { "$($_.Vendor): $($_.Result)" }) -join ", "
        $failures += "${name}: blocked vendor malicious detection ($blockedText)"
    }
    if ($blockedUnverifiable) {
        $failures += "${name}: cannot verify blocked vendor(s) ($($blockedVendorList -join ', ')) because VirusTotal reported ${mal} malicious hit(s) with only $($maliciousDetections.Count) per-engine malicious detail(s)"
    }

    $rows += "| ``$name`` | **${mal} / ${total}** | <= ${limit} | ${status} | $(Format-MarkdownCell $vendorsText) | [Report]($vtUrl) |"
}

$md = @(
    "### VirusTotal Security Gate",
    "",
    "| Artifact | Malicious | Budget | Status | Detections | Link |",
    "|---|---:|---:|---|---|---|"
) + $rows
$report = $md -join "`n"
Write-Output ""
Write-Output $report

if ($env:GITHUB_STEP_SUMMARY) {
    Add-Content -Path $env:GITHUB_STEP_SUMMARY -Value "`n$report`n" -Encoding UTF8
}

if ($failures.Count -gt 0) {
    throw "VirusTotal security gate FAILED: $($failures -join '; ')"
}
