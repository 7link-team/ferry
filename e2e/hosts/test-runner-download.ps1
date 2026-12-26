# Safe transport-boundary regression: no administrator rights or service changes.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.Net.Http
Add-Type -ReferencedAssemblies System.Net.Http -TypeDefinition @'
using System;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;
public class BrokenDownload : MemoryStream {
    public BrokenDownload(byte[] bytes) : base(bytes) {}
    public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken token) {
        if (Position > 0) throw new IOException("Simulated network interruption");
        return base.ReadAsync(buffer, offset, count, token);
    }
}
public class DownloadFixture : HttpMessageHandler {
    public string Scenario;
    public int Calls;
    public List<long> Offsets = new List<long>();
    public byte[] Payload = new byte[200000];
    public DownloadFixture(string scenario) {
        Scenario = scenario;
        for (int i = 0; i < Payload.Length; i++) Payload[i] = (byte)(i % 251);
    }
    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token) {
        Calls++;
        long offset = 0;
        if (request.Headers.Range != null) foreach (var range in request.Headers.Range.Ranges) offset = range.From.Value;
        Offsets.Add(offset);
        if (Scenario == "auth") return Task.FromResult(new HttpResponseMessage(HttpStatusCode.Unauthorized));
        if (Scenario == "unavailable") return Task.FromResult(new HttpResponseMessage(HttpStatusCode.ServiceUnavailable));
        if (Scenario == "transient" && Calls < 4) return Task.FromResult(new HttpResponseMessage(HttpStatusCode.ServiceUnavailable));
        bool broken = Calls == 1 && (Scenario == "resume" || Scenario == "ignore-range" || Scenario == "invalid-range");
        bool partial = offset > 0 && Scenario != "ignore-range";
        if (!partial) offset = 0;
        var bytes = new byte[Payload.Length - offset];
        Array.Copy(Payload, offset, bytes, 0, bytes.Length);
        var response = new HttpResponseMessage(partial ? HttpStatusCode.PartialContent : HttpStatusCode.OK);
        response.Content = broken ? (HttpContent)new StreamContent(new BrokenDownload(bytes)) : new ByteArrayContent(bytes);
        response.Content.Headers.ContentLength = bytes.Length;
        if (partial) response.Content.Headers.ContentRange = new ContentRangeHeaderValue(offset + (Scenario == "invalid-range" ? 1 : 0), Payload.Length - 1, Payload.Length);
        return Task.FromResult(response);
    }
}
public class LargeDownload : Stream {
    public override bool CanRead { get { return true; } }
    public override bool CanSeek { get { return false; } }
    public override bool CanWrite { get { return false; } }
    public override long Length { get { return 268435457; } }
    public override long Position { get; set; }
    public override int Read(byte[] buffer, int offset, int count) {
        int size = (int)Math.Min(count, Length - Position);
        Array.Clear(buffer, offset, size);
        Position += size;
        return size;
    }
    public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken token) {
        token.ThrowIfCancellationRequested();
        return Task.FromResult(Read(buffer, offset, count));
    }
    public override void Flush() { throw new NotSupportedException(); }
    public override long Seek(long offset, SeekOrigin origin) { throw new NotSupportedException(); }
    public override void SetLength(long value) { throw new NotSupportedException(); }
    public override void Write(byte[] buffer, int offset, int count) { throw new NotSupportedException(); }
}
public class LargeDownloadFixture : HttpMessageHandler {
    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token) {
        var response = new HttpResponseMessage(HttpStatusCode.OK);
        response.Content = new StreamContent(new LargeDownload());
        response.Content.Headers.ContentLength = 268435457;
        return Task.FromResult(response);
    }
}
'@
$tokens=$null; $errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot '../../scripts/runner-install.ps1'),[ref]$tokens,[ref]$errors)
if ($errors.Count) { throw ($errors | Out-String) }
$function=$ast.Find({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Save-Download' },$true)
if (-not $function) { throw 'Download function not found' }
# Execute the actual HttpClient timeout assignment without platform/service setup.
$timeout = $ast.Find({ param($node) $node -is [Management.Automation.Language.AssignmentStatementAst] -and $node.Left.Extent.Text -eq '$client.Timeout' }, $true)
$client = [Net.Http.HttpClient]::new()
try {
    . ([ScriptBlock]::Create($timeout.Extent.Text))
    if ($client.Timeout -ne [Threading.Timeout]::InfiniteTimeSpan) { throw 'Hidden installer HttpClient deadline' }
} finally { $client.Dispose() }
if ($function.Extent.Text -match 'FromSeconds') { throw 'Hidden installer download cancellation deadline' }
. ([ScriptBlock]::Create($function.Extent.Text))
# Its real progress helpers, with redirected-output rendering and recorded lines.
$state = $ast.Find({ param($node) $node -is [Management.Automation.Language.AssignmentStatementAst] -and $node.Left.Extent.Text -eq '$progress' }, $true)
. ([ScriptBlock]::Create($state.Extent.Text))
$progress.Live = $false
foreach ($helper in @('Get-StepSeconds','Show-Live','Write-StepLine','Start-Step','Complete-Step','Wait-Transfer')) {
    $definition = $ast.Find({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $helper }, $true)
    if (-not $definition) { throw "Progress helper not found: $helper" }
    . ([ScriptBlock]::Create($definition.Extent.Text))
}
$shown = [Collections.Generic.List[string]]::new()
function Write-Host { param([string]$Text) $shown.Add($Text) }
# Skip real backoff in the fixture while executing all production retry logic.
function Start-Sleep { param([int]$Seconds) }
$root=Join-Path ([IO.Path]::GetTempPath()) ('runner-download-test-'+[Guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $root
$previousToken=$env:FERRY_TOKEN
$env:FERRY_TOKEN='fixture-only'
try {
    # Execute the real metadata-validation statements, excluding platform/ACL/service effects.
    $source = $ast.Extent.Text
    $start = $source.IndexOf('    $metadata = [IO.File]::ReadAllText($metadataPath)')
    $end = $source.IndexOf('    $binary = Join-Path', $start)
    if ($start -lt 0 -or $end -le $start) { throw 'Metadata validation block not found' }
    $validate = [ScriptBlock]::Create($source.Substring($start, $end - $start))
    $metadataPath = Join-Path $root 'metadata'
    foreach ($value in @('268435457', '9223372036854775807', '0', '-1', '01', '1.5', '9223372036854775808')) {
        [IO.File]::WriteAllText($metadataPath, "1.2.3`nhttps://fixture.invalid/runner`n$('0' * 64)`n$value`n")
        $accepted = $true
        try { . $validate } catch { $accepted = $false }
        if ($accepted -ne ($value -in @('268435457', '9223372036854775807'))) { throw "Wrong size validation: $value" }
        Write-Output "PASS metadata-size $value"
    }
    $client = [Net.Http.HttpClient]::new([LargeDownloadFixture]::new())
    $largePath = Join-Path $root 'large-payload'
    try { Save-Download 'https://fixture.invalid/runner' $largePath 268435457 $false }
    finally { $client.Dispose() }
    if ((Get-Item -LiteralPath $largePath).Length -ne 268435457) { throw 'Large streamed download length mismatch' }
    Write-Output 'PASS large-payload 268435457'
    foreach ($scenario in @('resume','ignore-range','invalid-range','transient','auth','unavailable')) {
        $shown.Clear()
        $progress.Step = 1
        Start-Step 'Download Runner'
        $handler=[DownloadFixture]::new($scenario)
        $client=[Net.Http.HttpClient]::new($handler)
        $path=Join-Path $root $scenario
        $failed=$false
        try {
            Save-Download 'https://fixture.invalid/runner' $path $handler.Payload.Length ($scenario -eq 'auth')
        } catch {
            $failed=$true
            if ($scenario -eq 'invalid-range' -and $_.ToString() -notlike '*Content-Range*') { throw }
            if ($scenario -eq 'auth' -and $_.ToString() -notlike '*HTTP 401*') { throw }
            if ($scenario -eq 'unavailable' -and $_.ToString() -notlike '*HTTP 503*') { throw }
            if ($scenario -notin @('invalid-range','auth','unavailable')) { throw }
        } finally { $client.Dispose() }
        if ($failed -ne ($scenario -in @('invalid-range','auth','unavailable'))) { throw "Unexpected result: $scenario" }
        if (-not $failed) {
            $actual=[IO.File]::ReadAllBytes($path)
            if ([Convert]::ToBase64String($actual) -ne [Convert]::ToBase64String($handler.Payload)) { throw "Corrupt resumed output: $scenario" }
        }
        if ($scenario -in @('resume','ignore-range','invalid-range') -and $handler.Offsets[1] -ne 65536) { throw 'Did not resume at saved byte offset' }
        if ($scenario -eq 'transient' -and $handler.Calls -ne 4) { throw 'Transient retry stopped early' }
        if ($scenario -eq 'auth' -and $handler.Calls -ne 1) { throw 'Invalid token must not retry' }
        if ($scenario -eq 'unavailable' -and $handler.Calls -ne 10) { throw 'Retry limit differs from the displayed one' }
        # One plain line per retry, no terminal refresh characters.
        $text = $shown -join "`n"
        if ($text.Contains("`r") -or $text.Contains([string][char]27)) { throw 'Terminal codes in plain output' }
        if ($scenario -eq 'transient' -and ($shown.Count -ne 4 -or $shown[3] -notlike '`[2/6`] Download Runner: attempt 4/10 in 6s;*HTTP 503*')) { throw "Unexpected progress: $text" }
        if ($scenario -eq 'unavailable' -and $shown[-1] -notlike '`[2/6`] Download Runner: failed, attempt 10/10 (*') { throw "Unexpected failure state: $text" }
        Write-Output "PASS $scenario"
    }
} finally {
    $env:FERRY_TOKEN=$previousToken
    Remove-Item -LiteralPath $root -Recurse -Force
}
