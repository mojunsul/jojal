Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W { [DllImport("winmm.dll")] public static extern uint timeBeginPeriod(uint p);
 [DllImport("dwmapi.dll")] public static extern int DwmFlush(); }
"@
[W]::timeBeginPeriod(1) | Out-Null
$s = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
Write-Output "screen $($s.Width)x$($s.Height)"
$rnd = New-Object System.Random 3
$text = (1..400 | % { -join (1..(20 + $rnd.Next(100)) | % { [char](97 + $rnd.Next(26)) + $(if ($rnd.Next(6) -eq 0) { ' ' } else { '' }) }) }) -join "`r`n"
function New-Text($w, $h, $x, $y) {
  $f = New-Object System.Windows.Forms.Form
  $f.StartPosition = 'Manual'; $f.SetBounds($x, $y, $w, $h)
  $t = New-Object System.Windows.Forms.TextBox
  $t.Multiline = $true; $t.Dock = 'Fill'; $t.Font = New-Object System.Drawing.Font 'Consolas', 11; $t.Text = $text
  $f.Controls.Add($t); $f.Show(); $f
}
$back = New-Text $s.Width $s.Height 0 0
$w = [int]($s.Width * 0.6); $h = [int]($s.Height * 0.6)
$form = New-Text $w $h 0 0
$form.TopMost = $true
$clock = [Diagnostics.Stopwatch]::StartNew(); $n = 0
while ($clock.Elapsed.TotalSeconds -lt [int]$args[0]) {
  $t = $clock.Elapsed.TotalSeconds / 2.4 * 2 * [Math]::PI
  $form.Location = New-Object System.Drawing.Point ([int](($s.Width - $w) * (0.5 + 0.5 * [Math]::Sin($t * 1.5)))), ([int](($s.Height - $h) * (0.5 + 0.5 * [Math]::Sin($t * 2.5))))
  [System.Windows.Forms.Application]::DoEvents(); [W]::DwmFlush() | Out-Null; $n++
}
Write-Output "moves/s $([int]($n / $clock.Elapsed.TotalSeconds))"
