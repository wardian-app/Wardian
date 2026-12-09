param(
  [Parameter(Mandatory)] [string]$AppPath,
  [int]$ClientX,
  [int]$ClientY,
  [int]$ClientWidth,
  [int]$ClientHeight,
  [int]$Distance,
  [switch]$ReleaseHeldButton
)

$ErrorActionPreference = 'Stop'

Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Threading.Tasks;

public static class NativeTitlebarDrag {
    [StructLayout(LayoutKind.Sequential)]
    public struct Point {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Rect {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct GuiThreadInfo {
        public uint Size;
        public uint Flags;
        public IntPtr Active;
        public IntPtr Focus;
        public IntPtr Capture;
        public IntPtr MenuOwner;
        public IntPtr MoveSize;
        public IntPtr Caret;
        public Rect CaretRect;
    }

    [DllImport("user32.dll")]
    public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")]
    public static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")]
    public static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")]
    public static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")]
    public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")]
    public static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")]
    public static extern bool GetGUIThreadInfo(uint thread, ref GuiThreadInfo info);
    [DllImport("user32.dll")]
    public static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extraInfo);

    public static Task<int> WatchCancellation() {
        return Task.Run(() => Console.Read());
    }

    public static bool OwnsMouseGesture(IntPtr window) {
        var info = new GuiThreadInfo { Size = (uint)Marshal.SizeOf(typeof(GuiThreadInfo)) };
        return GetGUIThreadInfo(0, ref info)
            && info.Active == window
            && (info.MoveSize == window || GetAncestor(info.Capture, 2) == window)
            && GetForegroundWindow() == window;
    }
}
"@

# The harness gives each session a unique copy of the executable.
$fixtureApp = (Resolve-Path -LiteralPath $AppPath).Path
$fixtureProcess = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($fixtureApp)) |
  Where-Object { $_.Path -eq $fixtureApp -and $_.MainWindowHandle -ne [IntPtr]::Zero })
if ($fixtureProcess.Count -ne 1) {
  throw 'Expected exactly one visible window from the isolated native fixture.'
}
$window = $fixtureProcess[0].MainWindowHandle

# The runner uses this only after terminating a helper that announced a press.
if ($ReleaseHeldButton) {
  if ([NativeTitlebarDrag]::GetAsyncKeyState(1) -band 0x8000) {
    if (![NativeTitlebarDrag]::OwnsMouseGesture($window)) {
      throw 'The isolated fixture does not own the current mouse gesture.'
    }
    [NativeTitlebarDrag]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  }
  return
}

if ($ClientWidth -le 0 -or $ClientHeight -le 0 -or $Distance -eq 0) {
  throw 'The drag requires positive client dimensions and a nonzero distance.'
}

# Match the WebView's device pixels when Windows display scaling is enabled.
if ([NativeTitlebarDrag]::SetThreadDpiAwarenessContext([IntPtr](-4)) -eq [IntPtr]::Zero) {
  throw 'Unable to read native client coordinates in device pixels.'
}
$client = New-Object NativeTitlebarDrag+Rect
if (![NativeTitlebarDrag]::GetClientRect($window, [ref]$client) -or
    [Math]::Abs($client.Right - $ClientWidth) -gt 1 -or
    [Math]::Abs($client.Bottom - $ClientHeight) -gt 1) {
  throw 'The native fixture window and WebView client sizes differ.'
}
$point = New-Object NativeTitlebarDrag+Point
$point.X = $ClientX
$point.Y = $ClientY
if (![NativeTitlebarDrag]::ClientToScreen($window, [ref]$point)) {
  throw 'Unable to map the drag point to the isolated fixture window.'
}

# The caller can terminate this process before authorizing input. After that,
# stdin closure cancels the gesture through the button-up finally block.
[Console]::WriteLine('ready')
if ([Console]::Read() -ne [int][char]'g') {
  throw 'The isolated fixture drag was cancelled before input.'
}
$cancelled = [NativeTitlebarDrag]::WatchCancellation()
if ([NativeTitlebarDrag]::GetForegroundWindow() -ne $window) {
  throw 'The isolated fixture is not the foreground window.'
}
if ([NativeTitlebarDrag]::GetAncestor([NativeTitlebarDrag]::WindowFromPoint($point), 2) -ne $window) {
  throw 'The drag point is outside the isolated fixture window.'
}
if ([NativeTitlebarDrag]::GetAsyncKeyState(1) -band 0x8000) {
  throw 'The primary mouse button is already pressed.'
}
if (![NativeTitlebarDrag]::SetCursorPos($point.X, $point.Y)) {
  throw 'Unable to position the pointer in the isolated fixture.'
}
$actual = New-Object NativeTitlebarDrag+Point
if (![NativeTitlebarDrag]::GetCursorPos([ref]$actual) -or
    $actual.X -ne $point.X -or $actual.Y -ne $point.Y -or
    [NativeTitlebarDrag]::GetAncestor([NativeTitlebarDrag]::WindowFromPoint($actual), 2) -ne $window -or
    [NativeTitlebarDrag]::GetForegroundWindow() -ne $window) {
  throw 'The pointer did not reach the drag point in the isolated foreground window.'
}
if ($cancelled.IsCompleted) {
  throw 'The isolated fixture drag was cancelled before pressing.'
}
[Console]::WriteLine('pressing')
try {
  [NativeTitlebarDrag]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  # Give the WebView mousedown handler time to initiate the Windows move.
  for ($step = 1; $step -le 10; $step++) {
    Start-Sleep -Milliseconds 50
    if ($cancelled.IsCompleted) {
      throw 'The isolated fixture drag was cancelled.'
    }
    if ([NativeTitlebarDrag]::GetForegroundWindow() -ne $window) {
      throw 'The isolated fixture lost foreground ownership during the drag.'
    }
    $x = $point.X + [Math]::Round($Distance * $step / 10)
    if (![NativeTitlebarDrag]::SetCursorPos($x, $point.Y)) {
      throw 'Unable to move the pointer during the isolated fixture drag.'
    }
  }
} finally {
  [NativeTitlebarDrag]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  [Console]::WriteLine('released')
}
