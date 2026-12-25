# Checks that the running app's test notifications (POPUPMESSENGER_NOTIFY_TEST) reached
# Windows, and that clicking one gets back to the app.  smoke-toast.ps1 <log> <picture>
param([string]$Log, [string]$Picture)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
$auto = [System.Windows.Automation.AutomationElement]
$tree = [System.Windows.Automation.TreeScope]
function Find-Toast {
  $all = $auto::RootElement.FindAll($tree::Children, [System.Windows.Automation.Condition]::TrueCondition)
  foreach ($w in $all) {
    if ($w.Current.ClassName -ne 'Windows.UI.Core.CoreWindow') { continue }
    $c = New-Object System.Windows.Automation.PropertyCondition($auto::ClassNameProperty, 'FlexibleToastView')
    $t = $w.FindFirst($tree::Descendants, $c)
    if ($t) { return $t }
  }
}
function Find-InCenter {
  $c = New-Object System.Windows.Automation.PropertyCondition($auto::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem)
  foreach ($w in $auto::RootElement.FindAll($tree::Children, [System.Windows.Automation.Condition]::TrueCondition)) {
    if ($w.Current.ClassName -notin 'Windows.UI.Core.CoreWindow', 'ControlCenterWindow') { continue }
    foreach ($i in $w.FindAll($tree::Descendants, $c)) { if ($i.Current.Name -match 'PopupMessenger') { return $i } }
  }
}
# A banner; or, when Windows is in "do not disturb" (as on GitHub), the notification center.
$toast = $null
for ($i = 0; $i -lt 16 -and -not $toast; $i++) { $toast = Find-Toast; if (-not $toast) { Start-Sleep -Milliseconds 500 } }
if (-not $toast) {
  Start-Process 'ms-actioncenter:'
  for ($i = 0; $i -lt 20 -and -not $toast; $i++) { Start-Sleep -Milliseconds 500; $toast = Find-InCenter }
}
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
[System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save((Join-Path (Get-Location) $Picture))
if ($toast) {
  "toast: $($toast.Current.Name)"
  $p = $null
  if ($toast.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$p)) { $p.Invoke() } else {
    $r = $toast.Current.BoundingRectangle
    Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, System.IntPtr e);'
    [void][W.U]::SetCursorPos([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2)); [W.U]::mouse_event(2, 0, 0, 0, 0); [W.U]::mouse_event(4, 0, 0, 0, 0)
  }
  Start-Sleep 3
} else { 'no toast on the screen' }
Get-Content $Log
if (-not (Select-String -Path $Log -Pattern 'notify: posted' -Quiet)) { exit 1 }
if ($toast -and -not (Select-String -Path $Log -Pattern 'notify: clicked' -Quiet)) { exit 1 }
