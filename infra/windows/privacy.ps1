# Keep users' prompts off a Windows node's disk. Run elevated; the page-file part
# takes effect at the next restart.
$ErrorActionPreference = 'Continue'
# 1. Encrypt the page file with a key that exists only until shutdown.
fsutil behavior set EncryptPagingFile 1
# 2. No hibernation file (it would be a copy of memory). Undo: powercfg /hibernate on
powercfg /hibernate off
# 3. No crash dumps or error reports containing the model server's memory.
$k = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\ExcludedApplications'
if (-not (Test-Path $k)) { New-Item -Path $k | Out-Null }
foreach ($x in 'basalt.exe','llama-server.exe','fleet-node.exe','python.exe') { New-ItemProperty -Path $k -Name $x -Value 1 -PropertyType DWord -Force | Out-Null }
