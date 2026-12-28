[CmdletBinding()]
param(
    [string] $Version,
    [string] $BinaryPath = "target\x86_64-pc-windows-msvc\release\deskeye.exe",
    [string] $OutputDirectory = "dist",
    [string] $VcpkgInstalled = "vcpkg\installed\x64-windows-static"
)

$ErrorActionPreference = 'Stop'

if (-not $Version) {
    $manifest = Get-Content 'Cargo.toml' -Raw
    $match = [regex]::Match($manifest, '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"\s*$')
    if (-not $match.Success) {
        throw 'Could not read a stable package version from Cargo.toml.'
    }
    $Version = $match.Groups[1].Value
}

if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
    throw "Invalid release version: $Version"
}

$binary = (Resolve-Path $BinaryPath).Path
$llvmReadObj = Join-Path $env:LIBCLANG_PATH 'llvm-readobj.exe'
if (-not (Test-Path $llvmReadObj)) {
    throw "llvm-readobj.exe is required for dependency inspection: $llvmReadObj"
}

# Reject accidental x86 or ARM builds before making a release archive.
$pe = [System.IO.File]::ReadAllBytes($binary)
if ($pe.Length -lt 0x40 -or $pe[0] -ne 0x4d -or $pe[1] -ne 0x5a) {
    throw 'The Windows executable does not have a valid DOS/PE header.'
}
$peOffset = [BitConverter]::ToInt32($pe, 0x3c)
if ($peOffset -lt 0 -or $peOffset + 6 -gt $pe.Length -or
    $pe[$peOffset] -ne 0x50 -or $pe[$peOffset + 1] -ne 0x45) {
    throw 'The Windows executable has an invalid PE header.'
}
$machine = [BitConverter]::ToUInt16($pe, $peOffset + 4)
if ($machine -ne 0x8664) {
    throw ('Expected an x64 executable (PE machine 0x8664), got 0x{0:x4}.' -f $machine)
}

# Static OpenCV and the static MSVC CRT should leave only Windows-provided DLL
# imports. Fail packaging if a development/runtime DLL would need to ship.
$imports = & $llvmReadObj --coff-imports $binary 2>&1
if ($LASTEXITCODE -ne 0) {
    throw "Could not inspect executable imports: $imports"
}
$systemDirectory = Join-Path $env:SystemRoot 'System32'
$importNames = [regex]::Matches(($imports -join "`n"), '(?m)^\s*Name:\s*(?<name>[^\s]+)') |
    ForEach-Object { $_.Groups['name'].Value.Trim('"') } |
    Sort-Object -Unique
$nonSystemImports = @($importNames | Where-Object {
    $name = $_
    -not ($name.StartsWith('api-ms-win-', [StringComparison]::OrdinalIgnoreCase) -or
        $name.StartsWith('ext-ms-win-', [StringComparison]::OrdinalIgnoreCase) -or
        (Test-Path (Join-Path $systemDirectory $name)))
})
if ($nonSystemImports.Count -gt 0) {
    throw "The executable depends on non-Windows DLLs: $($nonSystemImports -join ', ')"
}

# Loading the executable and rendering help verifies that the packaged binary
# starts without a camera or an interactive terminal.
& $binary --help | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "The Windows executable failed its --help smoke test (exit $LASTEXITCODE)."
}

$output = [System.IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force -Path $output | Out-Null
$archive = Join-Path $output "deskeye_${Version}_windows_x64.zip"
$stage = Join-Path ([System.IO.Path]::GetTempPath()) "deskeye-package-$([guid]::NewGuid())"
$extracted = "$stage-extracted"

try {
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    Copy-Item $binary (Join-Path $stage 'deskeye.exe')
    Copy-Item 'README.md', 'LICENSE' -Destination $stage
    New-Item -ItemType Directory -Force -Path (Join-Path $stage 'docs') | Out-Null
    Copy-Item 'docs\reference.md' (Join-Path $stage 'docs\reference.md')

    $notices = [System.Collections.Generic.List[string]]::new()
    $notices.Add('DeskEye is licensed under the MIT License. See LICENSE.')
    $shareDirectory = Join-Path $VcpkgInstalled 'share'
    if (-not (Test-Path $shareDirectory)) {
        throw "vcpkg package metadata is missing: $shareDirectory"
    }
    $opencvCopyright = Join-Path $shareDirectory 'opencv4\copyright'
    if (-not (Test-Path $opencvCopyright)) {
        throw "The OpenCV license notice is missing: $opencvCopyright"
    }
    Get-ChildItem $shareDirectory -Directory | Sort-Object Name | ForEach-Object {
        $copyright = Join-Path $_.FullName 'copyright'
        if (Test-Path $copyright) {
            $notices.Add("`n===== $($_.Name) =====`n")
            $notices.Add((Get-Content $copyright -Raw).TrimEnd())
        }
    }
    Set-Content -Path (Join-Path $stage 'THIRD-PARTY-NOTICES.txt') -Value $notices -Encoding utf8

    if (Test-Path $archive) {
        Remove-Item $archive -Force
    }
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $archive -CompressionLevel Optimal

    # Verify ZIP integrity and its required top-level files before uploading.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $entries = @($zip.Entries | ForEach-Object { $_.FullName })
        foreach ($required in @('deskeye.exe', 'README.md', 'LICENSE', 'THIRD-PARTY-NOTICES.txt', 'docs/reference.md')) {
            if ($required -notin $entries) {
                throw "The Windows ZIP is missing $required"
            }
        }
        if ($entries | Where-Object { $_ -match '(?i)\.dll$' }) {
            throw 'The statically linked Windows ZIP unexpectedly contains DLL dependencies.'
        }
        if ($zip.Entries.Count -eq 0) {
            throw 'The Windows ZIP is empty.'
        }
    } finally {
        $zip.Dispose()
    }

    Expand-Archive -LiteralPath $archive -DestinationPath $extracted
    $extractedBinary = Join-Path $extracted 'deskeye.exe'
    & $extractedBinary --help | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "The extracted Windows executable failed its --help smoke test (exit $LASTEXITCODE)."
    }
    Write-Host "Created and verified $archive"
} finally {
    foreach ($temporaryPath in @($stage, $extracted)) {
        if (Test-Path $temporaryPath) {
            Remove-Item $temporaryPath -Recurse -Force
        }
    }
}
