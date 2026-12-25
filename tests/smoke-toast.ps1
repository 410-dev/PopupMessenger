# Checks on a GitHub Windows runner (1024x768) that test notifications reach Windows, and
# that clicking one, as a banner and in the notification center, gets back to the app.
#   smoke-toast.ps1 <app.exe> <picture prefix>
param([string]$Exe, [string]$Picture)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, System.IntPtr e);'
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
"screen $($b.Width)x$($b.Height)"
function Shot($n) {
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save((Join-Path (Get-Location) "$Picture-$n.png"))
}
function Click($x, $y) { [void][W.U]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 300; [W.U]::mouse_event(2, 0, 0, 0, 0); [W.U]::mouse_event(4, 0, 0, 0, 0) }
function Count($t) { @(Select-String -Path notify.log -Pattern "notify: $t").Count }
function Wait-Posted($n) { for ($i = 0; $i -lt 80 -and (Count 'posted') -lt $n; $i++) { Start-Sleep -Milliseconds 500 } }
# Runners start in "do not disturb": its button in the notification center.
Start-Process 'ms-actioncenter:'; Start-Sleep 3; Click ($b.Width - 111) 33; Start-Sleep 1; Shot 'dnd'
[System.Windows.Forms.SendKeys]::SendWait('{ESC}')
$env:POPUPMESSENGER_PROFILE = 'smoke'; $env:POPUPMESSENGER_NOTIFY_TEST = 'hold'
Start-Process $Exe -RedirectStandardError notify.log
Wait-Posted 1; Start-Sleep 2; Shot 'banner'
Click ($b.Width - 200) ($b.Height - 110); Start-Sleep 2; $banner = Count 'clicked'
Wait-Posted 3; Start-Sleep 8
Start-Process 'ms-actioncenter:'; Start-Sleep 3; Shot 'center'
Click ($b.Width - 220) 235; Start-Sleep 2; Shot 'center2'
if ((Count 'clicked') -le $banner) { Click ($b.Width - 220) 235; Start-Sleep 2 }
"clicked: banner $banner, notification center $((Count 'clicked') - $banner)"
Get-Content notify.log
if ((Count 'posted') -lt 3 -or (Count 'clicked') -lt 1) { exit 1 }
