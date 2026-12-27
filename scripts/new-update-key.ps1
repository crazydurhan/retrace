<#
.SYNOPSIS
    Makes the key pair that signs Retrace updates. Needed once.

.DESCRIPTION
    The private key signs releases and belongs in the GitHub secret UPDATE_SIGNING_KEY. The public
    key belongs in installer/update-key.pub. Replacing the pair later cuts off every installed copy
    from further updates, so an existing key is never overwritten.

.PARAMETER Folder
    Where the private key is stored. Keep it out of the repository and of synchronized folders.

.EXAMPLE
    .\dev -NewUpdateKey
#>
[CmdletBinding()]
param([string]$Folder = $env:USERPROFILE)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# Git for Windows brings OpenSSL along.
function Find-OpenSsl {
    $git = Get-Command "git" -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($git) {
        $root = Split-Path -Parent (Split-Path -Parent $git.Source)
        foreach ($path in @("usr\bin\openssl.exe", "mingw64\bin\openssl.exe")) {
            $candidate = Join-Path $root $path
            if (Test-Path -LiteralPath $candidate) {
                return $candidate
            }
        }
    }
    $found = Get-Command "openssl" -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) {
        return $found.Source
    }
    throw "OpenSSL was not found. It comes with Git for Windows: https://git-scm.com/download/win"
}

$openssl = Find-OpenSsl
$private = Join-Path $Folder "retrace-update-key.pem"
$der = Join-Path ([IO.Path]::GetTempPath()) ("retrace-key-{0}.der" -f [guid]::NewGuid())

if (Test-Path -LiteralPath $private) {
    Write-Host "Using the key that is already in $private"
}
else {
    & $openssl genpkey -algorithm ed25519 -out $private
    if ($LASTEXITCODE -ne 0) {
        throw "OpenSSL could not make the key."
    }
}

try {
    & $openssl pkey -in $private -pubout -outform DER -out $der
    if ($LASTEXITCODE -ne 0) {
        throw "OpenSSL could not read $private."
    }
    # The key itself is the end of the file.
    $bytes = [IO.File]::ReadAllBytes($der)
    $public = -join ($bytes[-32..-1] | ForEach-Object { $_.ToString("x2") })
}
finally {
    Remove-Item -LiteralPath $der -ErrorAction SilentlyContinue
}

Set-Clipboard -Value ([IO.File]::ReadAllText($private))

Write-Host ""
Write-Host "1. The private key is on the clipboard. Paste it as the value of a new secret named"
Write-Host "   UPDATE_SIGNING_KEY on the page that opens:"
Write-Host "   https://github.com/crazydurhan/retrace/settings/secrets/actions/new"
Write-Host "2. Keep a copy of this file in a safe place, and give it to nobody:"
Write-Host "   $private"
Write-Host "3. This public key goes into installer/update-key.pub. It is no secret:"
Write-Host ""
Write-Host "   $public" -ForegroundColor Green
Write-Host ""
Read-Host "Press Enter to open the page" | Out-Null
Start-Process "https://github.com/crazydurhan/retrace/settings/secrets/actions/new"
