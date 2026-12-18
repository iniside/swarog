# Registers or updates the daily Task Scheduler task "swarog targetsweep" (04:00),
# which deletes stale cargo build units from the main target dir and every slot's.
$ErrorActionPreference = 'Stop'

$taskName = 'swarog targetsweep'
$exe = 'G:/Projects/swarog/target/debug/targetsweep.exe'
$arguments = 'G:/Projects/swarog/target --slots G:/lore-work'

if (-not (Test-Path -LiteralPath $exe)) {
    throw "$exe is missing: build it first with cargo build -p targetsweep"
}

$action = New-ScheduledTaskAction -Execute $exe -Argument $arguments -WorkingDirectory 'G:/Projects/swarog'
$trigger = New-ScheduledTaskTrigger -Daily -At '04:00'
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -ExecutionTimeLimit (New-TimeSpan -Hours 2)

if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) {
    Set-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Settings $settings | Out-Null
    Write-Output "updated scheduled task '$taskName'"
} else {
    Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Settings $settings | Out-Null
    Write-Output "registered scheduled task '$taskName'"
}
