New-Item -ItemType Directory -Force out | Out-Null
Add-Type -Name K -Namespace W -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$z=[UIntPtr]::Zero
function Key($k){ [W.K]::keybd_event($k,0,0,$z); [W.K]::keybd_event($k,0,2,$z) }
[W.K]::keybd_event(0x5B,0,0,$z); Key 0x4E; [W.K]::keybd_event(0x5B,0,2,$z); Start-Sleep 3; Key 0x20; Start-Sleep 1; Key 0x1B; Start-Sleep 1
$id='io.github.mojunsul.jojal'; $k="HKCU:\Software\Classes\AppUserModelId\$id"; New-Item -Force $k | Out-Null
$icon="$env:LOCALAPPDATA\jojal-icon.png"; Set-ItemProperty $k DisplayName 'Jojal'; Set-ItemProperty $k IconUri $icon
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$i=0
foreach ($src in 'crates/app/assets/icon.png','probe/new.png','probe/new.png') {
  $i++; Copy-Item $src $icon -Force
  $x = New-Object Windows.Data.Xml.Dom.XmlDocument; $x.LoadXml("<toast><visual><binding template='ToastGeneric'><text>icon $i</text></binding></visual></toast>")
  [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($id).Show((New-Object Windows.UI.Notifications.ToastNotification $x))
  Start-Sleep 2
  $m = New-Object System.Drawing.Bitmap 1024,768; $g=[System.Drawing.Graphics]::FromImage($m); $g.CopyFromScreen(0,0,0,0,$m.Size); $m.Save("$pwd\out\i$i.png"); Start-Sleep 7
}
python -m pip install -q pillow
1..3 | % { python probe/show.py "out/i$_.png" 600 560 424 160 }
