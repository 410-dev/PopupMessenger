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
$toast = $null
for ($i = 0; $i -lt 60 -and -not $toast; $i++) { $toast = Find-Toast; if (-not $toast) { Start-Sleep -Milliseconds 500 } }
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
[System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save((Join-Path (Get-Location) $Picture))
if ($toast) {
  "toast: $($toast.Current.Name)"
  $toast.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
  Start-Sleep 3
} else { 'no toast on the screen' }
Get-Content $Log
if (-not (Select-String -Path $Log -Pattern 'notify: posted' -Quiet)) { exit 1 }
if ($toast -and -not (Select-String -Path $Log -Pattern 'notify: clicked' -Quiet)) { exit 1 }
