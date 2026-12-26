param(
    [Parameter(Mandatory = $true)][string]$Server,
    [string]$Name = 'ferry-runner-agent',
    # Install for the current user as a logon task: no elevation, the user's own
    # identity, profile and PATH; runs only while that user is logged on.
    [switch]$User
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# Progress: in a console the current step is redrawn in place on one line;
# redirected output only gets a plain line per state change. The last three
# steps are shown by the Runner's own service installer.
$progress = @{ Step = 0; Title = ''; Watch = [Diagnostics.Stopwatch]::new(); Drawn = [Diagnostics.Stopwatch]::StartNew()
    Live = $Host.Name -eq 'ConsoleHost' -and -not [Console]::IsOutputRedirected -and $env:TERM -ne 'dumb' }
function Get-StepSeconds { [int][Math]::Floor($progress.Watch.Elapsed.TotalSeconds) }
function Show-Live([string]$Text) {
    if (-not $progress.Live) { return }
    $width = 80
    try { if ([Console]::WindowWidth -gt 1) { $width = [Console]::WindowWidth } } catch { $width = 80 }
    # One column short of the edge, so that the line never wraps. System error
    # texts may be Chinese or Japanese: non-ASCII characters take two columns.
    $left = $width - 1
    $line = ''
    foreach ($character in "[$($progress.Step)/6] $($progress.Title)$Text".ToCharArray()) {
        $size = if ([int]$character -lt 128) { 1 } else { 2 }
        if ($size -gt $left) { break }
        $left -= $size
        $line += $character
    }
    [Console]::Write("`r" + $line + (' ' * $left))
    $progress.Drawn.Restart()
}
function Write-StepLine([string]$Text) {
    if ($progress.Live) { [Console]::Write("`r" + (' ' * ([Math]::Max(1, [Console]::WindowWidth) - 1)) + "`r") }
    Write-Host $Text
}
function Start-Step([string]$Title) {
    $progress.Step++
    $progress.Title = $Title
    $progress.Watch.Restart()
    if ($progress.Live) { Show-Live ': 0s' } else { Write-Host "[$($progress.Step)/6] $Title..." }
}
# Prints the final state of the current step, if one is open.
function Complete-Step([string]$Outcome) {
    if (-not $progress.Title) { return }
    $text = "[$($progress.Step)/6] $($progress.Title): $Outcome ($(Get-StepSeconds)s)"
    $progress.Title = ''
    if ($progress.Live) { [Console]::Write("`r" + $text.PadRight([Math]::Max($text.Length, [Console]::WindowWidth - 1)) + "`r`n") } else { Write-Host $text }
}
Write-Host "Preparing Runner installation from $Server..."
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $User -and -not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Open PowerShell as Administrator and run the installation command again.'
}
$serverUri = [Uri]$Server
if (-not $serverUri.IsAbsoluteUri -or $serverUri.Scheme -notin @('http', 'https') -or $serverUri.UserInfo -or $serverUri.Query -or $serverUri.Fragment) { throw 'Server must be an HTTP(S) URL without credentials, query or fragment.' }
# Server-verified metadata must itself arrive over an authenticated connection.
if ($serverUri.Scheme -eq 'http' -and $Server -cnotmatch '^http://(?:localhost|127\.0\.0\.1|\[::1\])(?::[0-9]{1,5})?(?:/|$)') {
    throw 'Remote servers require HTTPS; HTTP is allowed only on localhost, 127.0.0.1 or [::1].'
}
if ($Name -cnotmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}$') { throw 'Invalid service name.' }
if (-not $env:FERRY_TOKEN -or $env:FERRY_TOKEN -cnotmatch '^[a-zA-Z0-9._~-]+$') { throw 'Set FERRY_TOKEN to the enrolment token first.' }
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64' -and $env:PROCESSOR_ARCHITEW6432 -ne 'AMD64') { throw 'Only Windows x64 is supported.' }

# Never stage a privileged executable in a user-writable temporary directory.
# A current-user installation stages in that user's own profile instead.
$admins = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')
$system = [Security.Principal.SecurityIdentifier]::new('S-1-5-18')
$trustedInstaller = ([Security.Principal.NTAccount]::new('NT SERVICE\TrustedInstaller')).Translate([Security.Principal.SecurityIdentifier]).Value
$trusted = @($admins.Value, $system.Value, $identity.User.Value, $trustedInstaller)
$replace = [Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor [Security.AccessControl.FileSystemRights]::Delete -bor [Security.AccessControl.FileSystemRights]::ChangePermissions -bor [Security.AccessControl.FileSystemRights]::TakeOwnership
$write = $replace -bor [Security.AccessControl.FileSystemRights]::Write
$base = Get-Item -LiteralPath ([Environment]::GetFolderPath($(if ($User) { 'LocalApplicationData' } else { 'ProgramFiles' }))) -Force
$item = $base
while ($item) {
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse points are not allowed in the installation staging path.' }
    $acl = Get-Acl -LiteralPath $item.FullName
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw 'Untrusted installation staging path owner.' }
    $mask = if ($item.FullName -eq $base.FullName) { $write } else { $replace }
    foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        if ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) { continue }
        if ($rule.IdentityReference.Value -eq 'S-1-3-4') { continue }
        if ($rule.AccessControlType -eq [Security.AccessControl.AccessControlType]::Allow -and $rule.IdentityReference.Value -notin $trusted -and ($rule.FileSystemRights -band $mask)) { throw 'Untrusted write access to installation staging path.' }
    }
    $item = $item.Parent
}
$stage = Join-Path $base.FullName ('ferry-runner-install-' + [Guid]::NewGuid().ToString('N'))
$client = $null
try {
    $null = New-Item -ItemType Directory -Path $stage
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner($(if ($User) { $identity.User } else { $admins }))
    foreach ($sid in $(if ($User) { @($identity.User, $system) } else { @($admins, $system) })) {
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
    }
    # Set-Acl also writes the audit SACL, which an unprivileged user cannot.
    if ($User) { (Get-Item -LiteralPath $stage -Force).SetAccessControl($acl) } else { Set-Acl -LiteralPath $stage -AclObject $acl }
    Add-Type -AssemblyName System.Net.Http
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect = $false
    $client = [Net.Http.HttpClient]::new($handler)
    $client.Timeout = [Threading.Timeout]::InfiniteTimeSpan
    # Waits for a transfer while keeping the elapsed time visible. Not a deadline.
    function Wait-Transfer($Task, [string]$State) {
        while (-not $Task.IsCompleted) {
            if ([Threading.Tasks.Task]::WaitAny(@($Task), 250) -lt 0) { Show-Live ": $State, $(Get-StepSeconds)s" }
        }
        $Task.GetAwaiter().GetResult()
    }
    function Save-Download([Uri]$Url, [string]$Path, [long]$Limit, [bool]$Metadata) {
        $originalUrl = $Url
        # Only attempts that add no data count towards the limit.
        $attempts = 10
        $attempt = 0
        [long]$previous = 0
        while ($true) {
          $attempt++
          $Url = $originalUrl
          [long]$offset = if (-not $Metadata -and (Test-Path -LiteralPath $Path)) { (Get-Item -LiteralPath $Path).Length } else { 0 }
          if (-not $Metadata -and $offset -eq $Limit) { return }
          if ($offset -gt $Limit) { throw 'Download exceeds size limit.' }
          $retryable = $false
          $deadline = [Threading.CancellationTokenSource]::new()
          try {
            for ($redirect = 0; $redirect -le 5; $redirect++) {
                if (-not $Metadata -and $Url.Scheme -ne 'https') { throw 'Artifact URL and redirects must use HTTPS.' }
                $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $Url)
                $response = $null
                try {
                    if ($Metadata) { $request.Headers.Authorization = [Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $env:FERRY_TOKEN) }
                    if ($offset -gt 0) { $request.Headers.Range = [Net.Http.Headers.RangeHeaderValue]::new($offset, $null) }
                    $retryable = $true
                    $response = Wait-Transfer ($client.SendAsync($request, [Net.Http.HttpCompletionOption]::ResponseHeadersRead, $deadline.Token)) "connecting, attempt $attempt/$attempts"
                    $retryable = $false
                    if ([int]$response.StatusCode -ge 300 -and [int]$response.StatusCode -lt 400) {
                        if ($Metadata -or $redirect -eq 5 -or -not $response.Headers.Location) { throw 'Unexpected download redirect.' }
                        $Url = [Uri]::new($Url, $response.Headers.Location)
                        continue
                    }
                    $status = [int]$response.StatusCode
                    if (-not $response.IsSuccessStatusCode) {
                        # Expired redirected artifact links are refreshed from the original release URL.
                        $retryable = $status -in @(408, 429) -or $status -ge 500 -or (-not $Metadata -and $status -in @(401, 403))
                        throw "Download returned HTTP $status."
                    }
                    if ($status -eq 206) {
                        $range = $response.Content.Headers.ContentRange
                        if ($Metadata -or -not $range -or $range.Unit -ne 'bytes' -or $range.From -ne $offset -or $range.Length -ne $Limit -or $range.To -ge $Limit) { throw 'Invalid download Content-Range; nothing installed.' }
                    } elseif ($status -eq 200) {
                        if ($offset -gt 0) { Write-StepLine 'Server does not support resume; restarting download.' }
                        $offset = 0
                    } else { throw "Unexpected download HTTP $status." }
                    if ($response.Content.Headers.ContentLength -gt ($Limit - $offset)) { throw 'Download exceeds size limit.' }
                    $retryable = $true
                    $inputStream = Wait-Transfer ($response.Content.ReadAsStreamAsync()) "connecting, attempt $attempt/$attempts"
                    $retryable = $false
                    $mode = if ($offset -gt 0) { [IO.FileMode]::Append } else { [IO.FileMode]::Create }
                    $outputStream = [IO.File]::Open($Path, $mode, [IO.FileAccess]::Write, [IO.FileShare]::None)
                    try {
                        $buffer = [byte[]]::new(65536)
                        [long]$total = $offset
                        $state = 'receiving'
                        while ($true) {
                            $retryable = $true
                            $count = Wait-Transfer ($inputStream.ReadAsync($buffer, 0, $buffer.Length, $deadline.Token)) $state
                            $retryable = $false
                            if ($count -eq 0) { break }
                            $total += $count
                            if ($total -gt $Limit) { throw 'Download exceeds size limit.' }
                            $outputStream.Write($buffer, 0, $count)
                            if (-not $Metadata -and $progress.Live -and $progress.Drawn.ElapsedMilliseconds -ge 250) {
                                $state = '{0:N1} / {1:N1} MiB, attempt {2}/{3}' -f ($total / 1MB), ($Limit / 1MB), $attempt, $attempts
                                Show-Live ": $state, $(Get-StepSeconds)s"
                            }
                        }
                        if ((-not $Metadata -and $total -ne $Limit) -or ($null -ne $response.Content.Headers.ContentLength -and ($total - $offset) -ne $response.Content.Headers.ContentLength)) {
                            $retryable = $true
                            throw 'Download interrupted before all bytes arrived.'
                        }
                    } finally { $outputStream.Dispose(); $inputStream.Dispose() }
                    return
                } finally { if ($response) { $response.Dispose() }; $request.Dispose() }
            }
          } catch {
            if ($_.Exception -is [Management.Automation.PipelineStoppedException]) { throw }
            if (-not $retryable) { throw }
            [long]$saved = if (-not $Metadata -and (Test-Path -LiteralPath $Path)) { (Get-Item -LiteralPath $Path).Length } else { 0 }
            if ($saved -gt $previous) { $attempt = 0 }
            $previous = $saved
            if ($attempt -ge $attempts) { Complete-Step "failed, attempt $attempt/$attempts"; throw }
            $delay = [Math]::Max(2, [Math]::Min(10, $attempt * 2))
            $reason = $_.Exception.GetBaseException().Message -replace '\s+', ' '
            $next = 'attempt {0}/{1} in {2}s; saved {3:N1} MiB; {4}'
            if (-not $progress.Live) { Write-Host ("[$($progress.Step)/6] $($progress.Title): " + ($next -f ($attempt + 1), $attempts, $delay, ($saved / 1MB), $reason)) }
            for ($left = $delay; $left -gt 0; $left--) {
                Show-Live (': ' + ($next -f ($attempt + 1), $attempts, $left, ($saved / 1MB), $reason))
                Start-Sleep -Seconds 1
            }
          } finally { $deadline.Dispose() }
        }
    }
    $metadataPath = Join-Path $stage 'metadata'
    Start-Step 'Check release information'
    Save-Download ($Server.TrimEnd('/') + '/api/runners/install/x86_64-pc-windows-msvc') $metadataPath 8192 $true
    $metadata = [IO.File]::ReadAllText($metadataPath)
    $lines = $metadata.Split([char]10)
    if ($lines.Length -ne 5 -or $lines[4] -ne '' -or $lines[0] -cnotmatch '^[a-zA-Z0-9.+-]+$' -or $lines[2] -cnotmatch '^[0-9a-f]{64}$' -or $lines[3] -cnotmatch '^[1-9][0-9]{0,18}$') { throw 'Invalid installation metadata.' }
    $url = [Uri]$lines[1]
    if (-not $url.IsAbsoluteUri -or $url.Scheme -ne 'https') { throw 'Artifact URL must use HTTPS.' }
    $size = [long]$lines[3]
    $binary = Join-Path $stage 'ferry-runner.exe'
    Complete-Step "Runner $($lines[0])"
    Start-Step 'Download Runner'
    Save-Download $url $binary $size $false
    Complete-Step ('{0:N1} MiB' -f ($size / 1MB))
    Start-Step 'Verify size and SHA256'
    if ((Get-Item -LiteralPath $binary).Length -ne $size) { throw 'Artifact size mismatch; nothing installed.' }
    if ((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant() -cne $lines[2]) { throw 'Artifact SHA256 mismatch; nothing installed.' }
    Complete-Step 'ok'
    $installHelp = & $binary service install --help | Out-String
    if ($LASTEXITCODE -ne 0 -or $installHelp -notmatch '(?m)^\s+--rebind\b') {
        throw "Runner $($lines[0]) does not support connection rebinding. Update the Ferry server and copy a new connection command from the updated page. Nothing installed."
    }
    if ($User -and $installHelp -notmatch 'Windows logon task') {
        throw "Runner $($lines[0]) does not support current-user installation on Windows. Update the Ferry server, or install as a system service. Nothing installed."
    }
    # @(...) keeps an array: a one-element if-result unrolls to a string, and
    # splatting a string passes its characters as separate arguments.
    $scope = @(if ($User) { '--user' })
    Write-Host "Installing Runner $($lines[0]) as ${Name}$(if ($User) { ' for the current user' })..."
    # The token remains in the inherited environment, never the process argv.
    $previousStep = $env:FERRY_INSTALL_STEP
    try {
        $env:FERRY_INSTALL_STEP = $progress.Step
        & $binary service install --server $Server --name $Name --rebind @scope
    } finally { $env:FERRY_INSTALL_STEP = $previousStep }
    if ($LASTEXITCODE -ne 0) { throw "Native service installation failed (exit $LASTEXITCODE)." }
    if ($User) { Write-Host "Runner ${Name} installed for $($identity.Name); it starts at logon and runs while you are logged on. Check the host connection status in Ferry." }
    else { Write-Host "Runner service ${Name} installed. Check the host connection status in Ferry." }
} finally {
    Complete-Step 'failed'
    if ($client) { $client.Dispose() }
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
