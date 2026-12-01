using System.Runtime.InteropServices;

namespace Helios_Launcher.Windows;

/// <summary>
/// System-wide signals for the in-game overlay: a foreground-change hook, and the Ctrl+Shift+H hotkey. Helios
/// registers the hotkey only while a game is in front, so desktop apps keep the shortcut.
/// </summary>
internal sealed partial class ShellHooks : IDisposable
{
    private const int HotKeyId = 0x4845; // "HE"
    private const uint WmHotKey = 0x0312;
    private const uint ModControl = 0x2, ModShift = 0x4, ModNoRepeat = 0x4000;
    private const uint KeyH = 0x48;
    private const uint EventSystemForeground = 0x0003;

    private readonly nint _window;
    private readonly SubclassProc _subclass;
    private readonly WinEventProc _foregroundProc;
    private readonly nint _hook;
    private bool _registered;

    internal ShellHooks(nint window)
    {
        _window = window;
        _subclass = WindowProc;
        _foregroundProc = (_, _, _, _, _, _, _) => ForegroundChanged?.Invoke();
        SetWindowSubclass(window, _subclass, 1, 0);
        // Out-of-context: Windows calls back on this (UI) thread through its message loop.
        _hook = SetWinEventHook(EventSystemForeground, EventSystemForeground, 0, _foregroundProc, 0, 0, 0);
    }

    internal event Action? HotKeyPressed;
    internal event Action? ForegroundChanged;

    /// <summary>The shortcut, as shown in Settings and the overlay.</summary>
    internal const string HotKeyLabel = "Ctrl+Shift+H";

    internal void SetHotKey(bool enabled)
    {
        if (enabled == _registered)
            return;
        if (enabled)
            _registered = RegisterHotKey(_window, HotKeyId, ModControl | ModShift | ModNoRepeat, KeyH);
        else
        {
            UnregisterHotKey(_window, HotKeyId);
            _registered = false;
        }
    }

    private nint WindowProc(nint window, uint message, nint wParam, nint lParam, nuint id, nuint data)
    {
        if (message == WmHotKey && wParam == HotKeyId)
        {
            HotKeyPressed?.Invoke();
            return 0;
        }
        return DefSubclassProc(window, message, wParam, lParam);
    }

    public void Dispose()
    {
        SetHotKey(false);
        if (_hook != 0)
            UnhookWinEvent(_hook);
        RemoveWindowSubclass(_window, _subclass, 1);
    }

    private delegate nint SubclassProc(nint window, uint message, nint wParam, nint lParam, nuint id, nuint data);
    private delegate void WinEventProc(nint hook, uint eventType, nint window, int objectId, int childId, uint thread, uint time);

    [DllImport("comctl32.dll")][return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowSubclass(nint window, SubclassProc proc, nuint id, nuint data);
    [DllImport("comctl32.dll")][return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RemoveWindowSubclass(nint window, SubclassProc proc, nuint id);
    [DllImport("comctl32.dll")] private static extern nint DefSubclassProc(nint window, uint message, nint wParam, nint lParam);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool RegisterHotKey(nint window, int id, uint modifiers, uint key);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool UnregisterHotKey(nint window, int id);
    [DllImport("user32.dll")] private static extern nint SetWinEventHook(uint min, uint max, nint module, WinEventProc proc, uint process, uint thread, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool UnhookWinEvent(nint hook);
}
