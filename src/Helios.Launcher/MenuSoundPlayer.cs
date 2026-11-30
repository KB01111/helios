using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher;

internal enum MenuCue { Move, Scroll, Switch, Confirm, Back, Open }

/// <summary>One quiet audio stream for the launcher and its overlay.</summary>
internal sealed class MenuSoundPlayer
{
    private const uint AsyncMemory = 0x0004 | 0x0001 | 0x0002; // Memory, async, no system fallback.
    private readonly string _directory = Path.Combine(AppContext.BaseDirectory, "Assets", "MenuSounds");
    private readonly Dictionary<MenuCue, byte[]> _clips = [];
    private int _volume;
    private long _nextNavigation;
    private long _lastCueTime;
    private MenuCue? _lastCue;
    private readonly HashSet<MenuCue> _reported = [];

    internal void SetVolume(int volume)
    {
        if (volume == _volume)
            return;
        if (_clips.Count > 0)
            PlaySound(0, 0, 0); // End asynchronous playback before releasing its pinned buffer.
        _clips.Clear();
        _volume = volume;
        if (volume == 0)
        {
            _nextNavigation = 0;
            _lastCue = null;
        }
    }

    internal void Play(MenuCue cue)
    {
        if (_volume == 0)
            return;

        long now = Environment.TickCount64;
        bool navigation = cue is MenuCue.Move or MenuCue.Scroll;
        if ((navigation && now < _nextNavigation) || (_lastCue == cue && now - _lastCueTime < 55))
            return;

        var clip = GetClip(cue);
        if (clip is null)
            return;
        if (!PlaySound(Marshal.UnsafeAddrOfPinnedArrayElement(clip, 0), 0, AsyncMemory))
        {
            Report(cue, "Windows could not play it");
            return;
        }
        _lastCue = cue;
        _lastCueTime = now;
        // Give action sounds time to resolve before the next navigation tick can interrupt them.
        _nextNavigation = now + (cue == MenuCue.Scroll ? 115 : navigation ? 80 : 155);
    }

    private byte[]? GetClip(MenuCue cue)
    {
        if (_clips.TryGetValue(cue, out var cached))
            return cached;
        try
        {
            byte[] wave = File.ReadAllBytes(Path.Combine(_directory, $"{cue}.wav"));
            // All six bundled WAVs are mono PCM16 with a 44-byte header.
            if (wave.Length < 44 || wave.Length % 2 != 0 || !wave.AsSpan(36, 4).SequenceEqual("data"u8))
            {
                Report(cue, "the file is not a 16-bit PCM WAV");
                return null;
            }
            var clip = GC.AllocateArray<byte>(wave.Length, pinned: true);
            wave.CopyTo(clip, 0);
            var samples = MemoryMarshal.Cast<byte, short>(clip.AsSpan(44));
            for (int i = 0; i < samples.Length; i++)
                samples[i] = (short)(samples[i] * _volume / 100);
            _clips.Add(cue, clip);
            return clip;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            Report(cue, error.Message);
            return null;
        }
    }

    /// <summary>Notes a broken cue once in the diagnostics log; the menus keep working without it.</summary>
    private void Report(MenuCue cue, string reason)
    {
        if (!_reported.Add(cue))
            return;
        string entry = $"{DateTimeOffset.UtcNow:O} Menu sound {cue} unavailable: {reason}";
        System.Diagnostics.Debug.WriteLine(entry);
        Helios.Library.DiagnosticsLog.Append(Path.Combine(MainWindow.GetDataDirectory(), "audio.log"), entry);
    }

    internal static bool IsKeyboardMove(GettingFocusEventArgs args) =>
        args.InputDevice == FocusInputDeviceKind.Keyboard
        && args.Direction != FocusNavigationDirection.None
        && args.OldFocusedElement is not null
        && args.NewFocusedElement is not null
        && !ReferenceEquals(args.OldFocusedElement, args.NewFocusedElement);

    internal static void TrackScroll(ScrollViewer viewer, Action tick)
    {
        long wheelUntil = 0;
        bool dragging = false;
        double x = viewer.HorizontalOffset, y = viewer.VerticalOffset;

        viewer.AddHandler(UIElement.PointerWheelChangedEvent, new PointerEventHandler((_, _) =>
            wheelUntil = Environment.TickCount64 + 200), handledEventsToo: true);
        viewer.DirectManipulationStarted += (_, _) => dragging = true;
        viewer.DirectManipulationCompleted += (_, _) => dragging = false;
        viewer.ViewChanged += (_, _) =>
        {
            double nextX = viewer.HorizontalOffset, nextY = viewer.VerticalOffset;
            if (dragging || Environment.TickCount64 < wheelUntil)
            {
                if (Math.Max(Math.Abs(nextX - x), Math.Abs(nextY - y)) < 22)
                    return;
                tick();
            }
            x = nextX;
            y = nextY;
        };
    }

    [DllImport("winmm.dll", EntryPoint = "PlaySoundW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool PlaySound(nint wave, nint module, uint flags);
}
