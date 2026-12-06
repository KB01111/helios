using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace Helios_Launcher.Windows;

internal enum SwitcherKey { Open, OpenBackward, Next, Previous, Commit, Cancel, CloseSelected }

/// <summary>
/// Takes over Alt+Tab while Windows is in Xbox mode, so Helios can show its own switcher, and the Win-key tiling
/// shortcuts while tiling is on (<see cref="TilingKeys"/>). One hook serves both. A low-level keyboard hook
/// runs on its own thread with its own message loop: its callback only flips a flag and posts to the UI thread, so a
/// busy UI never delays typing (Windows drops hooks that answer slowly). Only Tab and the switcher's own keys are
/// swallowed, and only while Alt is held after an Alt+Tab; Alt itself always reaches the app. Keys Helios injects
/// (and any other injected input) pass straight through, which is how <see cref="ReleaseToWindows"/> hands an
/// Alt+Tab back to the Windows switcher.
/// </summary>
internal sealed partial class AltTabHook : IDisposable
{
    private const int WhKeyboardLl = 13;
    private const uint WmKeyDown = 0x100, WmSysKeyDown = 0x104, WmQuit = 0x12, WmMaskWin = 0x8001;
    private const uint LlkhfInjected = 0x10, LlkhfAltDown = 0x20;
    private const int VkTab = 0x09, VkReturn = 0x0D, VkShift = 0x10, VkControl = 0x11, VkMenu = 0x12, VkEscape = 0x1B,
        VkLeft = 0x25, VkUp = 0x26, VkRight = 0x27, VkDown = 0x28, VkDelete = 0x2E, VkLMenu = 0xA4, VkRMenu = 0xA5,
        VkLWin = 0x5B, VkRWin = 0x5C, VkF = 0x46, VkQ = 0x51;

    private readonly DispatcherQueue _queue;
    private readonly HookProc _proc;
    private Thread? _thread;
    private uint _threadId;
    private int _session;
    private int _nextSession;

    internal AltTabHook(DispatcherQueue queue)
    {
        _queue = queue;
        _proc = Callback;
    }

    /// <summary>Raised on the UI thread.</summary>
    internal event Action<SwitcherKey, int>? KeyPressed;

    /// <summary>
    /// A tiling shortcut, raised on the UI thread with the window that was in front when it was pressed. Key repeat
    /// repeats it, so holding a resize keeps resizing.
    /// </summary>
    internal event Action<TilingAction, nint>? TilingKeyPressed;

    /// <summary>Alt+Tab opens the Helios switcher (Xbox mode with the setting on).</summary>
    internal bool AltTab { get => _altTabKeys; set => _altTabKeys = value; }

    /// <summary>The Win-key tiling shortcuts are Helios's (tiling is on).</summary>
    internal bool TilingKeys { get => _tilingKeys; set => _tilingKeys = value; }

    // Read on the hook thread.
    private volatile bool _altTabKeys = true, _tilingKeys;

    // Swallow the matching release even after the shortcut session ends or the modifiers change.
    // Only the hook thread touches this set.
    private readonly HashSet<int> _consumed = [];

    internal bool IsRunning => _thread is not null;

    internal void SetEnabled(bool enabled)
    {
        if (enabled == IsRunning)
            return;
        if (enabled)
            Start();
        else
            Stop();
    }

    /// <summary>Ends this Alt+Tab without clearing a newer gesture already queued by the hook.</summary>
    internal void EndSession(int session) => Interlocked.CompareExchange(ref _session, 0, session);

    /// <summary>
    /// Gives this Alt+Tab to Windows: ends the session and replays Tab, which passes the hook as injected input while
    /// the player still holds Alt. Used when Helios has nothing to show.
    /// </summary>
    internal void ReleaseToWindows(int session)
    {
        if (Interlocked.CompareExchange(ref _session, 0, session) != session || !IsDown(VkMenu))
            return;
        Send([Key(VkTab, up: false), Key(VkTab, up: true)]);
    }

    /// <summary>
    /// Sends a harmless key so the Alt release that ends the switch does not open the menu bar of the window behind.
    /// </summary>
    internal static void SuppressAltMenu() => Send([Key(0xFF, up: false), Key(0xFF, up: true)]);

    private void Start()
    {
        var ready = new ManualResetEventSlim();
        _thread = new Thread(() =>
        {
            _threadId = GetCurrentThreadId();
            nint hook = SetWindowsHookEx(WhKeyboardLl, _proc, GetModuleHandle(null), 0);
            ready.Set();
            if (hook == 0)
                return;
            try
            {
                while (GetMessage(out var message, 0, 0, 0) > 0)
                {
                    if (message.Message == WmMaskWin && message.Window == 0)
                    {
                        // Sent from here, after the hook returned: a key between Win's press and release keeps the
                        // Start menu from opening when Win goes up.
                        Send([Key(0xFF, up: false), Key(0xFF, up: true)]);
                        continue;
                    }
                    TranslateMessage(ref message);
                    DispatchMessage(ref message);
                }
            }
            finally
            {
                UnhookWindowsHookEx(hook);
            }
        })
        { IsBackground = true, Name = "Helios Alt+Tab", Priority = ThreadPriority.AboveNormal };
        _thread.Start();
        ready.Wait(TimeSpan.FromSeconds(2));
    }

    private void Stop()
    {
        Volatile.Write(ref _session, 0);
        if (_threadId != 0)
            PostThreadMessage(_threadId, WmQuit, 0, 0);
        _thread = null;
        _threadId = 0;
    }

    private nint Callback(int code, nint message, nint data)
    {
        if (code < 0)
            return CallNextHookEx(0, code, message, data);
        var key = Marshal.PtrToStructure<KeyboardInput>(data);
        if ((key.Flags & LlkhfInjected) != 0)
            return CallNextHookEx(0, code, message, data);
        bool down = message == WmKeyDown || message == WmSysKeyDown;
        int vk = (int)key.VirtualKey;
        int session = Volatile.Read(ref _session);

        if (!down && _consumed.Remove(vk))
            return 1;
        if (down && session == 0 && TilingKeys && IsWinDown() && !IsDown(VkMenu) && Tiling(vk) is { } tiling)
        {
            _consumed.Add(vk);
            Post(tiling, GetForegroundWindow());
            PostThreadMessage(_threadId, WmMaskWin, 0, 0);
            return 1; // Swallowed, so Windows does not snap or open Task View too.
        }

        if (session == 0)
        {
            if (!AltTab)
                return CallNextHookEx(0, code, message, data);
            if (down && vk == VkTab && (key.Flags & LlkhfAltDown) != 0 && !IsDown(VkControl))
            {
                session = unchecked(++_nextSession);
                if (session == 0)
                    session = ++_nextSession;
                Volatile.Write(ref _session, session);
                _consumed.Add(vk);
                Post(IsDown(VkShift) ? SwitcherKey.OpenBackward : SwitcherKey.Open, session);
                return 1;
            }
            return CallNextHookEx(0, code, message, data);
        }

        if (vk is VkMenu or VkLMenu or VkRMenu)
        {
            if (!down)
            {
                EndSession(session);
                Post(SwitcherKey.Commit, session);
            }
            return CallNextHookEx(0, code, message, data);
        }
        SwitcherKey? action = vk switch
        {
            VkTab => IsDown(VkShift) ? SwitcherKey.Previous : SwitcherKey.Next,
            VkRight or VkDown => SwitcherKey.Next,
            VkLeft or VkUp => SwitcherKey.Previous,
            VkReturn => SwitcherKey.Commit,
            VkEscape => SwitcherKey.Cancel,
            VkDelete => SwitcherKey.CloseSelected,
            _ => null,
        };
        if (action is not { } chosen)
            return CallNextHookEx(0, code, message, data);
        if (down)
        {
            _consumed.Add(vk);
            if (chosen is SwitcherKey.Commit or SwitcherKey.Cancel)
                EndSession(session);
            Post(chosen, session);
        }
        return 1; // Swallow both the press and its release.
    }

    private void Post(SwitcherKey key, int session) => _queue.TryEnqueue(() => KeyPressed?.Invoke(key, session));

    private void Post(TilingAction action, nint target) => _queue.TryEnqueue(() => TilingKeyPressed?.Invoke(action, target));

    /// <summary>Win+Arrow focuses, with Shift moves, with Ctrl resizes; Win+F, Win+Shift+F, Win+Q and Win+Tab.</summary>
    private static TilingAction? Tiling(int vk)
    {
        bool shift = IsDown(VkShift), control = IsDown(VkControl);
        int arrow = vk switch { VkLeft => 0, VkRight => 1, VkUp => 2, VkDown => 3, _ => -1 };
        if (arrow >= 0)
            return (TilingAction)((control ? 8 : shift ? 4 : 0) + arrow);
        if (control)
            return null;
        return vk switch
        {
            VkF => shift ? TilingAction.Float : TilingAction.Fullscreen,
            VkQ when !shift => TilingAction.Close,
            VkTab when !shift => TilingAction.Switcher,
            _ => null,
        };
    }

    private static bool IsWinDown() => IsDown(VkLWin) || IsDown(VkRWin);

    private static bool IsDown(int vk) => (GetAsyncKeyState(vk) & 0x8000) != 0;

    public void Dispose() => Stop();

    private static Input Key(int vk, bool up) => new()
    {
        Type = 1, // INPUT_KEYBOARD
        Keyboard = new KeyboardEvent { VirtualKey = (ushort)vk, Flags = up ? 2u : 0u },
    };

    private static void Send(Input[] inputs) => SendInput((uint)inputs.Length, inputs, Marshal.SizeOf<Input>());

    [StructLayout(LayoutKind.Sequential)]
    private struct KeyboardInput
    {
        public uint VirtualKey, ScanCode, Flags, Time;
        public nint ExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KeyboardEvent
    {
        public ushort VirtualKey, ScanCode;
        public uint Flags, Time;
        public nint ExtraInfo;
    }

    // INPUT is a tagged union; the mouse member is the largest, so pad the keyboard member to its size.
    [StructLayout(LayoutKind.Explicit)]
    private struct Input
    {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public KeyboardEvent Keyboard;
        [FieldOffset(8)] private MousePadding _padding;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MousePadding
    {
        public int X, Y;
        public uint Data, Flags, Time;
        public nint ExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NativeMessage
    {
        public nint Window;
        public uint Message;
        public nint WParam, LParam;
        public uint Time;
        public int X, Y;
    }

    private delegate nint HookProc(int code, nint message, nint data);

    [DllImport("user32.dll", SetLastError = true)] private static extern nint SetWindowsHookEx(int id, HookProc proc, nint module, uint thread);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool UnhookWindowsHookEx(nint hook);
    [DllImport("user32.dll")] private static extern nint CallNextHookEx(nint hook, int code, nint message, nint data);
    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] private static extern int GetMessage(out NativeMessage message, nint window, uint min, uint max);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool TranslateMessage(ref NativeMessage message);
    [DllImport("user32.dll")] private static extern nint DispatchMessage(ref NativeMessage message);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool PostThreadMessage(uint thread, uint message, nint wParam, nint lParam);
    [DllImport("user32.dll")] private static extern uint SendInput(uint count, Input[] inputs, int size);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] private static extern nint GetForegroundWindow();
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern nint GetModuleHandle(string? name);
}
