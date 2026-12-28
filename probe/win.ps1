New-Item -ItemType Directory -Force out | Out-Null
Get-CimInstance Win32_OperatingSystem | Select-Object Caption, BuildNumber | Out-String
query session
Get-Service Wpn* | Out-String
Get-Process explorer, ShellExperienceHost, StartMenuExperienceHost -ErrorAction SilentlyContinue | Out-String
function Shot($n) {
  Add-Type -AssemblyName System.Windows.Forms, System.Drawing
  $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
  $m = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($m); $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $m.Save("$pwd\out\$n.png")
}
Shot 0
$id = 'io.github.mojunsul.jojal'
$k = "HKCU:\Software\Classes\AppUserModelId\$id"
New-Item -Force $k | Out-Null
Copy-Item crates/app/assets/icon.png "$env:LOCALAPPDATA\jojal-icon.png"
Set-ItemProperty $k DisplayName 'Jojal'
Set-ItemProperty $k IconUri "$env:LOCALAPPDATA\jojal-icon.png"
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$x = New-Object Windows.Data.Xml.Dom.XmlDocument
$x.LoadXml('<toast><visual><binding template="ToastGeneric"><text>Narae call</text><text>Jojal</text></binding></visual></toast>')
$t = New-Object Windows.UI.Notifications.ToastNotification $x
$n = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($id)
"setting: $($n.Setting)"
$n.Show($t)
Start-Sleep 2
Add-Type -Name K -Namespace W -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);'
$z=[UIntPtr]::Zero; [W.K]::keybd_event(0x5B,0,0,$z); [W.K]::keybd_event(0x4E,0,0,$z); [W.K]::keybd_event(0x4E,0,2,$z); [W.K]::keybd_event(0x5B,0,2,$z)
Start-Sleep 4; Shot 1
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root=[System.Windows.Automation.AutomationElement]::RootElement
foreach ($w in $root.FindAll('Children',[System.Windows.Automation.Condition]::TrueCondition)) { "WIN $($w.Current.Name) | $($w.Current.ClassName)"
  if ($w.Current.Name -match 'otification') { foreach ($e in $w.FindAll('Descendants',[System.Windows.Automation.Condition]::TrueCondition)) { "  $($e.Current.ControlType.ProgrammaticName) | $($e.Current.Name) | $($e.Current.AutomationId)" } } }
"history: $([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory($id).Count)"
Get-ItemProperty 'HKCU:\AppEvents\Schemes\Apps\.Default\Notification.Looping.Call\.Current' | Out-String
Get-ChildItem C:\Windows\Media\Ring* | Select-Object Name | Out-String
bash probe/show.sh out/1.png
exit 0
