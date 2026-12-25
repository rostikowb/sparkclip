param(
    [string]$CargoRunner = "",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutPath = "THIRD_PARTY_NOTICES.md"
)

$ErrorActionPreference = 'Stop'

function Invoke-Cargo([string[]]$CargoArgs) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($CargoRunner -and (Test-Path $CargoRunner)) {
            $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $CargoRunner @CargoArgs 2>&1
        } else {
            $out = & cargo @CargoArgs 2>&1
        }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($code -ne 0) {
        $out | ForEach-Object { Write-Host $_ }
        throw "cargo $($CargoArgs -join ' ') failed with exit code $code"
    }
    return @($out | ForEach-Object { $_.ToString() })
}

Write-Host ">>> Resolving normal runtime crates for target $Target..."
$treeLines = Invoke-Cargo @('tree', '-e', 'normal,no-proc-macro', '--prefix', 'none', '--target', $Target, '--locked', '-f', '{p}')

$runtimeKeys = New-Object 'System.Collections.Generic.HashSet[string]'
foreach ($line in $treeLines) {
    $trimmed = $line.Trim()
    if ($trimmed -match '^([A-Za-z0-9_\-]+) v([0-9]+\.[0-9]+\.[0-9]+[^\s]*)') {
        $name = $Matches[1]
        $ver  = $Matches[2]
        if ($name -ne 'sparkclip') {
            [void]$runtimeKeys.Add("$name|$ver")
        }
    }
}

Write-Host ">>> Loading Cargo metadata for $($runtimeKeys.Count) statically linked crates..."
$metaLines = Invoke-Cargo @('metadata', '--format-version', '1', '--filter-platform', $Target, '--locked')
$meta = ($metaLines -join "`n") | ConvertFrom-Json

$pkgs = @()
foreach ($p in $meta.packages) {
    if ($runtimeKeys.Contains("$($p.name)|$($p.version)")) {
        $pkgs += $p
    }
}
$pkgs = $pkgs | Sort-Object name, version

$repoRoot = Split-Path -Parent $PSScriptRoot
$flagLicensePath = Join-Path $repoRoot "assets/flags/LICENSE"

function Find-LicenseFile([string]$Dir, [string[]]$PreferredNames, [bool]$AllowLicenseFallback = $true) {
    $files = Get-ChildItem -Path $Dir -File -Force -ErrorAction SilentlyContinue
    foreach ($pref in $PreferredNames) {
        $hit = $files | Where-Object { $_.Name -ieq $pref } | Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    if ($AllowLicenseFallback) {
        $fallback = $files | Where-Object { $_.Name -imatch '^(LICENSE|COPYING|COPYRIGHT)' } | Select-Object -First 1
        if ($fallback) { return $fallback.FullName }
    }
    return $null
}

function Read-Trimmed([string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return "" }
    return ((Get-Content -LiteralPath $Path -Raw -Encoding UTF8) -replace "`r`n", "`n").Trim()
}

function Extract-CopyrightLines([string]$Text) {
    if (-not $Text) { return @() }
    $lines = $Text -split "`n"
    $hits = @()
    foreach ($l in $lines) {
        $t = $l.Trim()
        if (($t -cmatch '^(Copyright\s+(\(c\)|\(C\)|©|\[?[0-9]{4}|[A-Za-z])|©\s*\[?[0-9]{4})') -and ($t -notmatch 'notices are retained')) {
            $t = ($t -replace '\s+(or|and)\s*$', '').TrimEnd(',', ';')
            if ($t) { $hits += $t }
        }
    }
    return $hits | Select-Object -Unique
}

function Find-UnparsedCopyrightLine([string]$Text) {
    if (-not $Text) { return $null }
    foreach ($l in ($Text -split "`n")) {
        $t = $l.Trim()
        if (-not $t) { continue }
        if ($t -match '(?i)copyright|©') {
            if ($t -match '(?i)The above copyright notice' -or $t -match '(?i)AUTHORS OR COPYRIGHT HOLDERS' -or $t -match '(?i)notices are retained') {
                continue
            }
            return $t
        }
    }
    return $null
}

$slintPkgs = $pkgs | Where-Object { $_.license -match 'LicenseRef-Slint' }
$bsd2Pkgs  = $pkgs | Where-Object { $_.license -eq 'BSD-2-Clause' }
$bsd3Pkgs  = $pkgs | Where-Object { $_.license -eq 'BSD-3-Clause' }
$uniPkgs   = $pkgs | Where-Object { $_.license -match 'Unicode-3\.0' }
$zlibPkgs  = $pkgs | Where-Object { $_.license -eq 'Zlib' }
$iscPkgs   = $pkgs | Where-Object { $_.license -match '\bISC\b' }
$apacheOnlyPkgs = $pkgs | Where-Object { $_.license -eq 'Apache-2.0' }
$mitOnlyPkgs = $pkgs | Where-Object { $_.license -eq 'MIT' }

$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine("# Third-Party Notices")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("SparkClip is licensed under the MIT License (see ``LICENSE``). Binary distributions of SparkClip bundle or statically link the following third-party components and Rust crates for the Windows release target (``$Target``, generated from ``Cargo.lock`` via ``scripts/update-notices.ps1``).")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 1. Slint
[void]$sb.AppendLine("## 1. Slint UI Toolkit")
$slintList = ($slintPkgs | ForEach-Object { "``$($_.name) $($_.version)``" }) -join ", "
[void]$sb.AppendLine("- Crates: $slintList")
[void]$sb.AppendLine("- Website: https://slint.dev/")
[void]$sb.AppendLine("- License: **Slint Royalty-free License 2.0** (https://slint.dev/legal/royalty-free) / GPL-3.0-only")
[void]$sb.AppendLine("- SparkClip uses Slint under the Slint Royalty-free License 2.0 with the official **Made with Slint** attribution badge on the project repository and release pages.")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 2. flag-icons
[void]$sb.AppendLine("## 2. flag-icons (Country Flag SVGs)")
[void]$sb.AppendLine("- Source: https://github.com/lipis/flag-icons")
[void]$sb.AppendLine("- License: **MIT License**")
[void]$sb.AppendLine("")
[void]$sb.AppendLine('```text')
[void]$sb.AppendLine((Read-Trimmed $flagLicensePath))
[void]$sb.AppendLine('```')
[void]$sb.AppendLine("")
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 3. BSD-2-Clause crates (arrayref)
[void]$sb.AppendLine("## 3. BSD-2-Clause Rust Crates")
foreach ($p in $bsd2Pkgs) {
    $dir = Split-Path -Parent $p.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-BSD', 'LICENSE.txt', 'LICENSE.md', 'COPYING')
    $licText = Read-Trimmed $licPath
    if (-not $licText) {
        throw "Missing LICENSE file for BSD-2-Clause crate $($p.name) $($p.version) in $dir"
    }
    [void]$sb.AppendLine("### ``$($p.name) $($p.version)`` ($($p.license))")
    if ($p.repository) { [void]$sb.AppendLine("- Repository: $($p.repository)") }
    [void]$sb.AppendLine("")
    [void]$sb.AppendLine('```text')
    [void]$sb.AppendLine($licText)
    [void]$sb.AppendLine('```')
    [void]$sb.AppendLine("")
}
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 4. BSD-3-Clause crates (tiny-skia, tiny-skia-path)
[void]$sb.AppendLine("## 4. BSD-3-Clause Rust Crates")
foreach ($p in $bsd3Pkgs) {
    $dir = Split-Path -Parent $p.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-BSD', 'LICENSE.txt', 'LICENSE.md')
    $licText = Read-Trimmed $licPath
    if (-not $licText) {
        throw "Missing LICENSE file for BSD-3-Clause crate $($p.name) $($p.version) in $dir"
    }
    [void]$sb.AppendLine("### ``$($p.name) $($p.version)`` ($($p.license))")
    if ($p.repository) { [void]$sb.AppendLine("- Repository: $($p.repository)") }
    [void]$sb.AppendLine("")
    [void]$sb.AppendLine('```text')
    [void]$sb.AppendLine($licText)
    [void]$sb.AppendLine('```')
    [void]$sb.AppendLine("")
}
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 5. Unicode-3.0 crates
[void]$sb.AppendLine("## 5. Unicode-3.0 Rust Crates")
$uniList = ($uniPkgs | ForEach-Object { "``$($_.name) $($_.version)``" }) -join ", "
[void]$sb.AppendLine("- Crates: $uniList")
$uniSample = $uniPkgs | Select-Object -First 1
if ($uniSample) {
    $dir = Split-Path -Parent $uniSample.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-UNICODE', 'LICENSE.txt')
    $licText = Read-Trimmed $licPath
    if ($licText) {
        [void]$sb.AppendLine("")
        [void]$sb.AppendLine('```text')
        [void]$sb.AppendLine($licText)
        [void]$sb.AppendLine('```')
    }
}
[void]$sb.AppendLine("")
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 6. Zlib crates
[void]$sb.AppendLine("## 6. Zlib Rust Crates")
foreach ($p in $zlibPkgs) {
    $dir = Split-Path -Parent $p.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-ZLIB', 'LICENSE.txt', 'LICENSE.md')
    $licText = Read-Trimmed $licPath
    if (-not $licText) {
        throw "Missing LICENSE file for Zlib crate $($p.name) $($p.version) in $dir"
    }
    [void]$sb.AppendLine("### ``$($p.name) $($p.version)`` ($($p.license))")
    if ($p.repository) { [void]$sb.AppendLine("- Repository: $($p.repository)") }
    [void]$sb.AppendLine("")
    [void]$sb.AppendLine('```text')
    [void]$sb.AppendLine($licText)
    [void]$sb.AppendLine('```')
    [void]$sb.AppendLine("")
}
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 6b. ISC crates (including composite expressions such as `(MIT OR Apache-2.0) AND ISC`)
if ($iscPkgs.Count -gt 0) {
    [void]$sb.AppendLine("## 6b. ISC-Licensed Rust Crates")
    foreach ($p in $iscPkgs) {
        $dir = Split-Path -Parent $p.manifest_path
        $licPath = Find-LicenseFile $dir @('LICENSE-ISC', 'LICENSE-ISC.txt', 'LICENSE', 'LICENSE.txt', 'COPYING')
        $licText = Read-Trimmed $licPath
        if (-not $licText) {
            throw "Missing ISC LICENSE file for crate $($p.name) $($p.version) in $dir"
        }
        [void]$sb.AppendLine("### ``$($p.name) $($p.version)`` ($($p.license))")
        if ($p.repository) { [void]$sb.AppendLine("- Repository: $($p.repository)") }
        $mitPath = Find-LicenseFile $dir @('LICENSE-MIT', 'LICENSE-MIT.txt') $false
        $mitText = Read-Trimmed $mitPath
        $mitCopyrights = Extract-CopyrightLines $mitText
        if ($mitCopyrights.Count -gt 0) {
            [void]$sb.AppendLine("- Additional MIT notice: $($mitCopyrights -join '; ')")
        }
        [void]$sb.AppendLine("")
        [void]$sb.AppendLine('```text')
        [void]$sb.AppendLine($licText)
        [void]$sb.AppendLine('```')
        [void]$sb.AppendLine("")
    }
    [void]$sb.AppendLine("---")
    [void]$sb.AppendLine("")
}

# 7. MIT-only crates (including verbatim rusqlite notice & bundled SQLite public domain)
[void]$sb.AppendLine("## 7. MIT-Licensed Rust Crates (Verbatim Notices)")
$rusqlitePkg = $mitOnlyPkgs | Where-Object { $_.name -eq 'rusqlite' } | Select-Object -First 1
if ($rusqlitePkg) {
    $dir = Split-Path -Parent $rusqlitePkg.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-MIT', 'LICENSE.txt')
    $licText = Read-Trimmed $licPath
    [void]$sb.AppendLine("### ``rusqlite $($rusqlitePkg.version)`` & ``libsqlite3-sys`` (with bundled SQLite in the Public Domain)")
    [void]$sb.AppendLine("")
    [void]$sb.AppendLine('```text')
    [void]$sb.AppendLine($licText)
    [void]$sb.AppendLine('```')
    [void]$sb.AppendLine("")
}

# Verified upstream crates.io tarballs whose `Cargo.toml` `include` list omits a standalone
# LICENSE file (never substitute Cargo `authors` as fabricated copyright holders).
$knownOmittedMitTarballs = @{
    'taffy|0.15.1' = 'MIT License (upstream crate tarball omits a standalone LICENSE file; repository: https://github.com/DioxusLabs/taffy)'
}

[void]$sb.AppendLine("### Other MIT-Only Crates & Copyright Holders")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("Each crate below is distributed under the MIT License (same permission notice and warranty disclaimer as reproduced above):")
[void]$sb.AppendLine("")
foreach ($p in ($mitOnlyPkgs | Where-Object { $_.name -ne 'rusqlite' })) {
    $dir = Split-Path -Parent $p.manifest_path
    $pkgKey = "$($p.name)|$($p.version)"
    $licPath = Find-LicenseFile $dir @('LICENSE', 'LICENSE-MIT', 'LICENSE.txt', 'LICENSE.md')
    $licText = Read-Trimmed $licPath
    if (-not $licText) {
        if ($knownOmittedMitTarballs.ContainsKey($pkgKey)) {
            [void]$sb.AppendLine("- **``$($p.name) $($p.version)``** — $($knownOmittedMitTarballs[$pkgKey])")
            continue
        }
        throw "Missing LICENSE file for MIT crate $($p.name) $($p.version) in $dir"
    }
    $cLines = Extract-CopyrightLines $licText
    if ($cLines.Count -gt 0) {
        [void]$sb.AppendLine("- **``$($p.name) $($p.version)``** — $($cLines -join '; ')")
    } else {
        $unparsed = Find-UnparsedCopyrightLine $licText
        if ($unparsed) {
            throw "Failed to parse copyright notice in $licPath for $($p.name) $($p.version): $unparsed"
        }
        if ($licText -match 'Permission is hereby granted, free of charge') {
            [void]$sb.AppendLine("- **``$($p.name) $($p.version)``** — MIT License (upstream LICENSE file omits a copyright holder line; permission notice reproduced above)")
        } else {
            throw "Unexpected LICENSE file content in $licPath for $($p.name) $($p.version)"
        }
    }
}
[void]$sb.AppendLine("")
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 8. Apache-2.0 crates and NOTICE files
[void]$sb.AppendLine("## 8. Apache-2.0 Crates, License Text & Bundled NOTICE Files")
$apacheList = ($apacheOnlyPkgs | ForEach-Object { "``$($_.name) $($_.version)``" }) -join ", "
if ($apacheList) {
    [void]$sb.AppendLine("- Apache-2.0-only crates: $apacheList")
}
[void]$sb.AppendLine("- Dual-licensed ``Apache-2.0 OR MIT`` / ``BSD-3-Clause OR Apache-2.0`` crates (including ``resvg``, ``usvg``, ``moxcms``, ``pxfm``, ``windows``, ``image``, ``sha2``, ``serde``, ``serde_json``, ``toml``, ``parley``, ``swash``, ``skrifa``) are used under their respective Apache-2.0 or MIT terms.")
[void]$sb.AppendLine("")

$apacheText = ""
$apacheCandidates = @()
$apacheCandidates += $apacheOnlyPkgs
$apacheCandidates += ($pkgs | Where-Object { $_.license -match 'Apache-2\.0' })
foreach ($cand in $apacheCandidates) {
    $dir = Split-Path -Parent $cand.manifest_path
    $licPath = Find-LicenseFile $dir @('LICENSE-APACHE', 'LICENSE-APACHE.txt', 'LICENSE-APACHE.md', 'LICENSE-2.0.txt', 'LICENSE', 'LICENSE.txt') $false
    if ($licPath) {
        $txt = Read-Trimmed $licPath
        if ($txt -match 'Apache License' -and $txt -match 'Version 2\.0') {
            $apacheText = $txt
            break
        }
    }
}
if ($apacheText) {
    [void]$sb.AppendLine("### Apache License, Version 2.0 (Full Text)")
    [void]$sb.AppendLine("")
    [void]$sb.AppendLine('```text')
    [void]$sb.AppendLine($apacheText)
    [void]$sb.AppendLine('```')
    [void]$sb.AppendLine("")
}

$noticeFound = $false
foreach ($p in $pkgs) {
    $dir = Split-Path -Parent $p.manifest_path
    $noticePath = Find-LicenseFile $dir @('NOTICE', 'NOTICE.txt', 'NOTICE.md') $false
    if ($noticePath) {
        $noticeText = Read-Trimmed $noticePath
        if ($noticeText) {
            if (-not $noticeFound) {
                [void]$sb.AppendLine("### Upstream ``NOTICE`` Files")
                $noticeFound = $true
            }
            [void]$sb.AppendLine("#### ``$($p.name) $($p.version)``")
            [void]$sb.AppendLine('```text')
            [void]$sb.AppendLine($noticeText)
            [void]$sb.AppendLine('```')
            [void]$sb.AppendLine("")
        }
    }
}
[void]$sb.AppendLine("---")
[void]$sb.AppendLine("")

# 9. Complete Inventory Table
[void]$sb.AppendLine("## 9. Complete Windows Release Dependency Inventory (``$Target``)")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("| Crate | Version | License |")
[void]$sb.AppendLine("|---|---|---|")
foreach ($p in $pkgs) {
    $lic = if ($p.license) { $p.license } else { "See crate repository" }
    [void]$sb.AppendLine("| ``$($p.name)`` | ``$($p.version)`` | ``$lic`` |")
}

$finalText = (($sb.ToString() -replace "`r`n", "`n").TrimEnd() + "`n")
[System.IO.File]::WriteAllText($OutPath, $finalText, (New-Object System.Text.UTF8Encoding($false)))
Write-Host ">>> Wrote $OutPath with $($pkgs.Count) statically linked runtime crates."
