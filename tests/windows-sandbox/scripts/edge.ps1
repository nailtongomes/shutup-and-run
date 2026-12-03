# A job that opens Microsoft Edge in a visible window and waits, like a robot
# with a browser: cancelling it must close every msedge.exe it started.
$edge = Start-Process msedge.exe -ArgumentList "--new-window", "--no-first-run", "about:blank" -PassThru
Write-Output "started edge $($edge.Id)"
Start-Sleep -Seconds 600
