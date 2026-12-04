# A job that asks for more memory than its limit, 16 MiB at a time: under a
# job's "memory" it must fail with an out-of-memory error of its own. "Stop",
# so the first refusal ends the loop and the script exits 1; "holding N MiB"
# is only written once N MiB are really held.
$ErrorActionPreference = "Stop"
$held = New-Object System.Collections.ArrayList
try {
    for ($i = 1; $i -le 128; $i++) {
        [void]$held.Add((New-Object byte[] (16MB)))
        Write-Output "holding $($i * 16) MiB"
    }
} catch {
    Write-Output "refused at $($held.Count * 16 + 16) MiB: $($_.Exception.GetType().Name)"
    exit 1
}
Write-Output "never refused"
