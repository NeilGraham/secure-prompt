# Task "QwenOnDemand", for a model PC that is used over SSH. Runs llama-server only while
# someone uses it and for some minutes after (the user's choice, "spr keep"; it is in the
# file "keep"), so that the next session starts at once. It ends earlier when the PC's
# owner needs the graphics card or clicks "Pause AI sharing".
$beat = 'C:\llm\logs\heartbeat'
$a = @(Get-Content C:\llm\llama-args.txt | Where-Object { $_.Trim() -and -not $_.StartsWith('#') } | ForEach-Object { $_.Trim() })
$p = Start-Process -FilePath C:\llm\bin\llama-server.exe -ArgumentList $a -WorkingDirectory C:\llm -WindowStyle Hidden -PassThru
$busy = 0
while ($true) {
  Start-Sleep 3
  if (-not $p -or -not (Get-Process -Id $p.Id -ErrorAction SilentlyContinue)) { break }
  $minutes = 0
  [void][int]::TryParse((Get-Content C:\llm\logs\keep -TotalCount 1 -ErrorAction SilentlyContinue), [ref]$minutes)
  $minutes = [Math]::Max(0, [Math]::Min($minutes, 720))
  $b = Get-Item $beat -ErrorAction SilentlyContinue
  $quiet = if ($b) { ((Get-Date) - $b.LastWriteTime).TotalSeconds } else { [double]::MaxValue }
  # With no session our model does nothing, so any load on the card is the owner's.
  if ($quiet -gt 30) {
    $load = 0
    [void][int]::TryParse((nvidia-smi --query-gpu=utilization.gpu --format=csv,noheader,nounits | Select-Object -First 1), [ref]$load)
    if ($load -ge 40) { $busy++ } else { $busy = 0 }
  } else { $busy = 0 }
  if ((Test-Path C:\llm\owner\pause) -or $busy -ge 2 -or $quiet -gt 30 + 60 * $minutes) { Stop-Process -Id $p.Id -Force; break }
}
