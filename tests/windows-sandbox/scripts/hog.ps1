# A job that asks for more memory than its limit, 16 MiB at a time: under a
# job's "memory" it must fail with an out-of-memory error of its own.
$held = New-Object System.Collections.ArrayList
for ($i = 1; $i -le 128; $i++) {
    [void]$held.Add((New-Object byte[] (16MB)))
    Write-Output "holding $($i * 16) MiB"
}
Write-Output "never refused"
