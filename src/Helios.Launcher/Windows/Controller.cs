using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace Helios_Launcher.Windows;

/// <summary>Switcher is a quick double press of the Xbox button, like returning to the last app on a console.</summary>
internal enum ControllerAction { Up, Down, Left, Right, Confirm, Back, PreviousTab, NextTab, Search, Favorite, Menu, PreviousFilter, NextFilter, View, Guide, Switcher }

/// <summary>How much of the controller Helios listens to.</summary>
internal enum ControllerMode
{
    /// <summary>Nothing is polled.</summary>
    Off,
    /// <summary>Helios is in the background: only the Xbox button is read, at a low rate, to open the overlay.</summary>
    GuideOnly,
    /// <summary>Helios (or its overlay) is in front: every button navigates.</summary>
    Full,
}

internal sealed class Controller
{
    private const uint LeftTriggerBit = 0x10000;
    private const uint RightTriggerBit = 0x20000;
    private const uint GuideBit = 0x0400;
    private readonly DispatcherQueue _queue;
    private readonly DispatcherQueueTimer _timer;
    private ControllerMode _mode;
    private static bool _guideUnavailable;
    private uint? _connected;
    private ulong _nextDiscovery;
    private uint _previous;
    private uint _direction;
    private ulong _nextRepeat;
    private bool _needsNeutral;
    private ulong _lastGuide;
    private DispatcherQueueTimer? _rumbleStop;

    /// <summary>A second Xbox button press within this window counts as a double press.</summary>
    private const ulong DoublePressMs = 380;

    internal event Action<ControllerAction>? ActionReceived;

    internal Controller(DispatcherQueue queue)
    {
        _queue = queue;
        _timer = queue.CreateTimer();
        _timer.Interval = PollInterval;
        _timer.Tick += (_, _) => Poll();
    }

    // In the background a game owns the controller; a slower poll is plenty for one button and costs nothing.
    private TimeSpan PollInterval => TimeSpan.FromMilliseconds(_mode == ControllerMode.GuideOnly ? 50 : 16);

    // With no controller connected, only look for one occasionally.
    private TimeSpan DiscoveryInterval => TimeSpan.FromMilliseconds(_mode == ControllerMode.GuideOnly ? 2000 : 650);

    internal ControllerMode Mode => _mode;

    internal void SetActive(bool active) => SetMode(active ? ControllerMode.Full : ControllerMode.Off);

    internal void SetMode(ControllerMode mode)
    {
        if (mode == _mode)
            return;
        _mode = mode;
        if (mode == ControllerMode.Off || (mode == ControllerMode.GuideOnly && _guideUnavailable))
        {
            _timer.Stop();
            return;
        }
        // A button held through the switch (the Xbox button that opened the overlay) must be released first.
        _needsNeutral = true;
        _previous = _direction = 0;
        _nextDiscovery = 0;
        _timer.Interval = PollInterval;
        _timer.Start();
    }

    private void Poll()
    {
        ulong now = (ulong)Environment.TickCount64;
        if (!ReadState(now, out var input))
        {
            if (_timer.Interval != DiscoveryInterval)
                _timer.Interval = DiscoveryInterval;
            return;
        }
        if (_timer.Interval != PollInterval)
            _timer.Interval = PollInterval;

        if (_mode == ControllerMode.GuideOnly)
        {
            if (_guideUnavailable)
            {
                _timer.Stop();
                return;
            }
            uint guide = input.Gamepad.Buttons & GuideBit;
            if (_needsNeutral)
            {
                _needsNeutral = guide != 0;
                return;
            }
            if (guide != 0 && (_previous & GuideBit) == 0)
            {
                EmitGuide(now);
                if (_mode != ControllerMode.GuideOnly)
                    return; // SetMode reset the edge state for the new mode; keep it.
            }
            _previous = guide;
            return;
        }

        // D-pad, Menu, View, Guide, A, B, X, Y, LB, RB. Triggers are folded in as virtual bits above the XInput range.
        uint buttons = (uint)(input.Gamepad.Buttons & 0xF73F);
        const byte triggerThreshold = 140;
        if (input.Gamepad.LeftTrigger >= triggerThreshold) buttons |= LeftTriggerBit;
        if (input.Gamepad.RightTrigger >= triggerThreshold) buttons |= RightTriggerBit;
        uint direction = buttons & 15;
        if (direction == 0)
        {
            int x = input.Gamepad.ThumbX;
            int y = input.Gamepad.ThumbY;
            const int deadZone = 18000;
            if (Math.Max(Math.Abs(x), Math.Abs(y)) >= deadZone)
                direction = Math.Abs(x) > Math.Abs(y) ? (x < 0 ? 4u : 8u) : (y < 0 ? 2u : 1u);
        }

        if (_needsNeutral)
        {
            _needsNeutral = buttons != 0 || direction != 0;
            return;
        }

        uint pressed = buttons & ~_previous;
        _previous = buttons;
        if (direction != _direction || (direction != 0 && now >= _nextRepeat))
        {
            _nextRepeat = now + (direction == _direction ? 115UL : 330UL);
            _direction = direction;
            if ((direction & 1) != 0) Emit(ControllerAction.Up);
            else if ((direction & 2) != 0) Emit(ControllerAction.Down);
            else if ((direction & 4) != 0) Emit(ControllerAction.Left);
            else if ((direction & 8) != 0) Emit(ControllerAction.Right);
        }
        if ((pressed & GuideBit) != 0) EmitGuide(now);
        else if ((pressed & 0x1000) != 0) Emit(ControllerAction.Confirm);
        else if ((pressed & 0x2000) != 0) Emit(ControllerAction.Back);
        else if ((pressed & 0x0100) != 0) Emit(ControllerAction.PreviousTab);
        else if ((pressed & 0x0200) != 0) Emit(ControllerAction.NextTab);
        else if ((pressed & 0x4000) != 0) Emit(ControllerAction.Search);
        else if ((pressed & 0x8000) != 0) Emit(ControllerAction.Favorite);
        else if ((pressed & 0x0010) != 0) Emit(ControllerAction.Menu);
        else if ((pressed & 0x0020) != 0) Emit(ControllerAction.View);
        else if ((pressed & LeftTriggerBit) != 0) Emit(ControllerAction.PreviousFilter);
        else if ((pressed & RightTriggerBit) != 0) Emit(ControllerAction.NextFilter);
    }

    private bool ReadState(ulong now, out XInputState state)
    {
        state = default;
        if (_connected is { } port)
        {
            if (GetState(port, out state) == 0)
                return true;
            _connected = null;
            _needsNeutral = true;
            _previous = _direction = 0;
        }
        if (now < _nextDiscovery)
            return false;

        // Probing empty slots is the expensive part of XInput, so the background mode probes rarely.
        _nextDiscovery = now + (_mode == ControllerMode.Full ? 650UL : 2000UL);
        for (uint slot = 0; slot < 4; slot++)
        {
            if (GetState(slot, out state) != 0)
                continue;
            _connected = slot;
            return true;
        }
        return false;
    }

    private void Emit(ControllerAction action) => ActionReceived?.Invoke(action);

    // The first press acts at once (no added latency); a quick second press asks for the app switcher. The timestamp
    // survives mode changes, because the first press usually moves Helios from background to full polling.
    private void EmitGuide(ulong now)
    {
        if (_lastGuide != 0 && now - _lastGuide <= DoublePressMs)
        {
            _lastGuide = 0;
            Emit(ControllerAction.Switcher);
            return;
        }
        _lastGuide = now;
        Emit(ControllerAction.Guide);
    }

    /// <summary>A short, light buzz in the right motor: the detent as the switcher ring clicks to the next app.</summary>
    internal void Tick()
    {
        if (_connected is not { } port || _mode != ControllerMode.Full)
            return;
        var vibration = new XInputVibration { Left = 0, Right = 14000 };
        if (XInputSetState(port, ref vibration) != 0)
            return;
        if (_rumbleStop is null)
        {
            _rumbleStop = _queue.CreateTimer();
            _rumbleStop.Interval = TimeSpan.FromMilliseconds(38);
            _rumbleStop.IsRepeating = false;
            _rumbleStop.Tick += (_, _) => StopRumble();
        }
        _rumbleStop.Stop();
        _rumbleStop.Start();
    }

    private void StopRumble()
    {
        if (_connected is not { } port)
            return;
        var still = default(XInputVibration);
        XInputSetState(port, ref still);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XInputState
    {
        public uint Packet;
        public XInputGamepad Gamepad;
        public uint Reserved; // XInputGetStateEx may write a trailing padding field.
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XInputGamepad
    {
        public ushort Buttons;
        public byte LeftTrigger, RightTrigger;
        public short ThumbX, ThumbY, RightThumbX, RightThumbY;
    }

    /// <summary>
    /// XInputGetStateEx (ordinal 100) also reports the Xbox button, which the documented XInputGetState hides.
    /// Windows has shipped it in xinput1_4.dll since Windows 8; if it is ever missing, Helios falls back and the
    /// Xbox button simply does nothing.
    /// </summary>
    private static uint GetState(uint slot, out XInputState state)
    {
        if (!_guideUnavailable)
        {
            try
            {
                return XInputGetStateEx(slot, out state);
            }
            catch (EntryPointNotFoundException)
            {
                _guideUnavailable = true;
            }
        }
        return XInputGetState(slot, out state);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XInputVibration
    {
        public ushort Left, Right;
    }

    [DllImport("xinput1_4.dll")]
    private static extern uint XInputSetState(uint slot, ref XInputVibration vibration);

    [DllImport("xinput1_4.dll")]
    private static extern uint XInputGetState(uint slot, out XInputState state);

    [DllImport("xinput1_4.dll", EntryPoint = "#100")]
    private static extern uint XInputGetStateEx(uint slot, out XInputState state);
}
