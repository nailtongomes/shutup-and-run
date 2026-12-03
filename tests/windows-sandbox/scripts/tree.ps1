# A job that starts a child and waits: cancelling it must end the child too
# (the Job Object). Prints the child's process id for the test to look for.
$child = Start-Process powershell.exe -ArgumentList "-NoProfile", "-Command", "Start-Sleep -Seconds 600" -PassThru -WindowStyle Hidden
Write-Output "started child $($child.Id)"
Start-Sleep -Seconds 600
