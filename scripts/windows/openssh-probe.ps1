#Requires -Version 5.1
<#
.SYNOPSIS
    Read-only OpenSSH diagnostics for the Fernruf Windows foundation.

.DESCRIPTION
    Records how ssh.exe, ssh-keygen.exe, ssh-add.exe and ssh-agent.exe resolve on
    this machine, what the binaries are, where the user configuration lives, how
    the Windows OpenSSH agent is exposed and whether the private key directory has
    weak ACL entries.

    The script does not read private key contents, does not print agent key
    material, does not change files, services or environment variables, and does
    not install or repair anything. Run it as the normal desktop user, not as
    Administrator, so that the collected ACLs match the ones Fernruf sees.

.EXAMPLE
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\windows\openssh-probe.ps1

.EXAMPLE
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\windows\openssh-probe.ps1 -OutputPath .\openssh-probe.txt
#>
[CmdletBinding()]
param(
    [string]$OutputPath
)

$ErrorActionPreference = 'Continue'
$script:Lines = New-Object System.Collections.Generic.List[string]

function Add-Line {
    param([string]$Text = '')
    $script:Lines.Add($Text)
}

function Add-Section {
    param([string]$Title)
    Add-Line ''
    Add-Line ('== ' + $Title + ' ==')
}

function Add-Field {
    param([string]$Name, [string]$Value)
    Add-Line ($Name + ': ' + $Value)
}

function Format-NativeError {
    param($ErrorRecord)
    return ($ErrorRecord.Exception.Message -replace '\r?\n', ' ')
}

# [Environment]::SystemDirectory uses GetSystemDirectory under the hood, which
# is what the product resolver must use. The inherited %SystemRoot% is only a
# fallback for unusual hosts.
$system32 = [System.Environment]::SystemDirectory
if ([string]::IsNullOrEmpty($system32)) {
    $systemRoot = $env:SystemRoot
    if ([string]::IsNullOrEmpty($systemRoot)) {
        $systemRoot = 'C:\Windows'
    }
    $system32 = Join-Path $systemRoot 'System32'
}
$opensshDir = Join-Path $system32 'OpenSSH'

$tools = @('ssh.exe', 'ssh-keygen.exe', 'ssh-add.exe', 'ssh-agent.exe')
$expected = @{}
foreach ($tool in $tools) {
    $expected[$tool] = Join-Path $opensshDir $tool
}

Add-Line 'Fernruf OpenSSH probe'
Add-Line ('timestamp: ' + (Get-Date).ToString('yyyy-MM-ddTHH:mm:ssK'))
Add-Line ('computer: ' + $env:COMPUTERNAME)
Add-Line ('user: ' + $env:USERNAME)
Add-Line ('user profile: ' + $env:USERPROFILE)
Add-Line ('windows: ' + [System.Environment]::OSVersion.VersionString)
Add-Line ('powershell: ' + $PSVersionTable.PSVersion.ToString())
Add-Line 'note: read-only; no private key or agent key material is printed'

Add-Section 'Executables'
foreach ($tool in $tools) {
    $path = $expected[$tool]
    Add-Line ''
    Add-Line ('-- ' + $tool + ' --')
    if (Test-Path -LiteralPath $path) {
        Add-Field 'expected path' $path
        try {
            $item = Get-Item -LiteralPath $path
            Add-Field 'size' $item.Length.ToString()
            Add-Field 'file version' ([string]$item.VersionInfo.FileVersion)
            Add-Field 'product version' ([string]$item.VersionInfo.ProductVersion)
            try {
                Add-Field 'sha256' (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash
            }
            catch {
                Add-Field 'sha256 error' (Format-NativeError $_)
            }
            try {
                $signature = Get-AuthenticodeSignature -LiteralPath $item.FullName
                Add-Field 'signature' ([string]$signature.Status)
                if ($null -ne $signature.SignerCertificate) {
                    Add-Field 'signer' $signature.SignerCertificate.Subject
                    Add-Field 'signer thumbprint' $signature.SignerCertificate.Thumbprint
                }
                if ($null -ne $signature.TimeStamperCertificate) {
                    Add-Field 'timestamp signer' $signature.TimeStamperCertificate.Subject
                }
            }
            catch {
                Add-Field 'signature error' (Format-NativeError $_)
            }
            if ($tool -eq 'ssh.exe') {
                try {
                    # PowerShell 5.1 turns native stderr into error records and
                    # prefixes the captured text with "ssh.exe :". Route the
                    # call through cmd.exe so the version line stays plain.
                    $versionOutput = (& cmd.exe /d /c ('"' + $path + '" -V 2>&1') | Out-String).Trim()
                    Add-Field 'ssh -V' $versionOutput
                }
                catch {
                    Add-Field 'ssh -V error' (Format-NativeError $_)
                }
            }
        }
        catch {
            Add-Field 'inspection error' (Format-NativeError $_)
        }
    }
    else {
        Add-Field 'expected path' ($path + ' (missing)')
    }

    try {
        $commands = @(Get-Command $tool -All -ErrorAction SilentlyContinue)
        if ($commands.Count -eq 0) {
            Add-Field 'PATH lookup' 'not found'
        }
        else {
            foreach ($command in $commands) {
                $source = [string]$command.Source
                if ([string]::IsNullOrEmpty($source)) {
                    $source = [string]$command.Name
                }
                Add-Field 'PATH lookup' ($source + ' [' + $command.CommandType + ']')
            }
        }
    }
    catch {
        Add-Field 'PATH lookup error' (Format-NativeError $_)
    }
}

Add-Section 'Path shadowing'
try {
    $currentDirectory = (Get-Location).Path
    $shadow = Join-Path $currentDirectory 'ssh.exe'
    Add-Field 'current directory ssh.exe' ($shadow + ' exists=' + (Test-Path -LiteralPath $shadow))
}
catch {
    Add-Field 'current directory check error' (Format-NativeError $_)
}
$pathEntries = @($env:PATH -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
$seen = @{}
foreach ($entry in $pathEntries) {
    $expanded = [System.Environment]::ExpandEnvironmentVariables($entry.Trim())
    if ($seen.ContainsKey($expanded.ToLowerInvariant())) {
        continue
    }
    $seen[$expanded.ToLowerInvariant()] = $true
    $candidate = Join-Path $expanded 'ssh.exe'
    if (Test-Path -LiteralPath $candidate) {
        Add-Field 'PATH ssh.exe' $candidate
    }
}

Add-Section 'Agent'
try {
    $service = Get-Service -Name 'ssh-agent' -ErrorAction Stop
    Add-Field 'service' $service.Name
    Add-Field 'status' ([string]$service.Status)
    try {
        Add-Field 'start type' ([string]$service.StartType)
    }
    catch {
        Add-Field 'start type' ('unavailable: ' + (Format-NativeError $_))
    }
}
catch {
    Add-Field 'service' ('not found: ' + (Format-NativeError $_))
}

try {
    $agents = @(Get-Process -Name 'ssh-agent' -ErrorAction SilentlyContinue)
    if ($agents.Count -eq 0) {
        Add-Field 'ssh-agent processes' 'none'
    }
    else {
        foreach ($agent in $agents) {
            Add-Field 'ssh-agent process' ('pid=' + $agent.Id + ' session=' + $agent.SessionId)
        }
    }
}
catch {
    Add-Field 'ssh-agent processes error' (Format-NativeError $_)
}

$pipeName = 'openssh-ssh-agent'
try {
    $pipes = [System.IO.Directory]::GetFiles('\\.\pipe\')
    $pipeMatches = @($pipes | Where-Object { $_.EndsWith('\' + $pipeName, [System.StringComparison]::OrdinalIgnoreCase) })
    if ($pipeMatches.Count -eq 0) {
        Add-Field 'named pipe' ($pipeName + ' not present')
    }
    else {
        foreach ($pipeMatch in $pipeMatches) {
            Add-Field 'named pipe' $pipeMatch
        }
    }
}
catch {
    Add-Field 'named pipe error' (Format-NativeError $_)
}

if ([string]::IsNullOrEmpty($env:SSH_AUTH_SOCK)) {
    Add-Field 'SSH_AUTH_SOCK' 'not set (expected for the Windows agent)'
}
else {
    Add-Field 'SSH_AUTH_SOCK' $env:SSH_AUTH_SOCK
}

$sshAdd = $expected['ssh-add.exe']
if (Test-Path -LiteralPath $sshAdd) {
    try {
        $job = Start-Job -ScriptBlock {
            param([string]$Executable)
            $output = (& cmd.exe /d /c ('"' + $Executable + '" -l 2>&1') | Out-String).Trim()
            'exit=' + $LASTEXITCODE
            $output
        } -ArgumentList $sshAdd
        $finished = Wait-Job -Job $job -Timeout 10
        if ($null -ne $finished) {
            $result = @(Receive-Job -Job $job)
            foreach ($line in $result) {
                Add-Field 'ssh-add -l' ([string]$line)
            }
        }
        else {
            Stop-Job -Job $job
            Add-Field 'ssh-add -l' 'timed out after 10 seconds'
        }
        Remove-Job -Job $job
    }
    catch {
        Add-Field 'ssh-add -l error' (Format-NativeError $_)
    }
}
else {
    Add-Field 'ssh-add -l' 'skipped: expected ssh-add.exe is missing'
}

Add-Section '.ssh layout'
$sshHome = Join-Path $env:USERPROFILE '.ssh'
Add-Field '.ssh path' $sshHome
if (-not (Test-Path -LiteralPath $sshHome)) {
    Add-Field '.ssh state' 'missing'
}
else {
    try {
        $acl = Get-Acl -LiteralPath $sshHome
        Add-Field 'owner' ([string]$acl.Owner)
        foreach ($rule in $acl.Access) {
            Add-Field 'ace' (
                [string]$rule.IdentityReference + ' | ' +
                [string]$rule.FileSystemRights + ' | ' +
                [string]$rule.AccessControlType + ' | inherited=' + $rule.IsInherited
            )
        }
    }
    catch {
        Add-Field 'acl error' (Format-NativeError $_)
    }

    try {
        $items = @(Get-ChildItem -LiteralPath $sshHome -Force -ErrorAction Stop)
        if ($items.Count -eq 0) {
            Add-Field 'items' 'none'
        }
        foreach ($item in $items) {
            $kind = 'file'
            if ($item.PSIsContainer) {
                $kind = 'directory'
            }
            Add-Field 'item' ($item.Name + ' | ' + $kind + ' | bytes=' + $item.Length)
        }
    }
    catch {
        Add-Field 'items error' (Format-NativeError $_)
    }

    $wellKnownSids = @{
        'S-1-1-0'      = 'Everyone'
        'S-1-5-32-545' = 'BUILTIN\Users'
        'S-1-5-11'     = 'Authenticated Users'
        'S-1-5-4'      = 'INTERACTIVE'
    }
    $checked = @($sshHome, (Join-Path $sshHome 'config'), (Join-Path $sshHome 'known_hosts'))
    foreach ($checkedPath in $checked) {
        if (-not (Test-Path -LiteralPath $checkedPath)) {
            continue
        }
        try {
            $acl = Get-Acl -LiteralPath $checkedPath
            $weak = @()
            foreach ($rule in $acl.Access) {
                if ($rule.AccessControlType -ne 'Allow') {
                    continue
                }
                try {
                    $sid = $rule.IdentityReference.Translate(
                        [System.Security.Principal.SecurityIdentifier]
                    ).Value
                }
                catch {
                    continue
                }
                if (-not $wellKnownSids.ContainsKey($sid)) {
                    continue
                }
                if ([string]$rule.FileSystemRights -match 'FullControl|Modify|Write|CreateFiles|AppendData|Delete') {
                    $weak += ($wellKnownSids[$sid] + ':' + [string]$rule.FileSystemRights)
                }
            }
            if ($weak.Count -eq 0) {
                Add-Field 'weak acl' ($checkedPath + ' | none')
            }
            else {
                Add-Field 'weak acl' ($checkedPath + ' | ' + ($weak -join '; '))
            }
        }
        catch {
            Add-Field 'weak acl error' ($checkedPath + ' | ' + (Format-NativeError $_))
        }
    }
}

Add-Section 'Related environment'
foreach ($name in @('SSH_AUTH_SOCK', 'SSH_ASKPASS', 'DISPLAY', 'GIT_SSH', 'GIT_SSH_COMMAND')) {
    $value = [System.Environment]::GetEnvironmentVariable($name)
    if ([string]::IsNullOrEmpty($value)) {
        Add-Field $name 'not set'
    }
    else {
        Add-Field $name $value
    }
}

Add-Section 'System-wide client config'
foreach ($path in @(
    (Join-Path $env:ProgramData 'ssh\ssh_config'),
    (Join-Path $env:ProgramData 'ssh\ssh_config.d')
)) {
    Add-Field 'path' ($path + ' exists=' + (Test-Path -LiteralPath $path))
}

$text = ($script:Lines -join [System.Environment]::NewLine) + [System.Environment]::NewLine
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    Write-Output $text
}
else {
    $resolved = [System.IO.Path]::GetFullPath($OutputPath)
    Set-Content -LiteralPath $resolved -Value $text -Encoding UTF8
    Write-Output ('OpenSSH probe written to ' + $resolved)
}
