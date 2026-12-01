using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher.Graphics;

/// <summary>
/// A frame-rate readout for checking that the dashboard keeps up with high refresh displays (Ctrl+Shift+F).
/// While it shows, it listens to every XAML frame, which makes the UI thread render at the display's full rate; that
/// is the point of the measurement, and the reason it is off unless asked for. Each half second it shows the average
/// frame rate, the longest frame (a hitch shows up here long before it moves the average) and the display's refresh
/// rate. With headless inspection on, it starts by itself and also writes one line per second to frames.txt.
/// </summary>
internal sealed class FrameRateMeter
{
    private const int TimingInfoSize = 292;

    private readonly FrameworkElement _chip;
    private readonly TextBlock _label;
    private readonly string? _log;
    private long _windowStart, _last, _logStart;
    private int _frames, _logFrames;
    private double _worst, _logWorst;
    private bool _running;

    internal FrameRateMeter(FrameworkElement chip, TextBlock label)
    {
        _chip = chip;
        _label = label;
        if (Inspection.Folder is { } folder)
            _log = Path.Combine(folder, "frames.txt");
    }

    internal void Toggle()
    {
        if (_running)
            Stop();
        else
            Start();
    }

    internal void Start()
    {
        if (_running)
            return;
        _running = true;
        _chip.Visibility = Visibility.Visible;
        _label.Text = "Measuring…";
        _last = _windowStart = _logStart = 0;
        _frames = _logFrames = 0;
        _worst = _logWorst = 0;
        CompositionTarget.Rendering += Rendering;
    }

    internal void Stop()
    {
        if (!_running)
            return;
        _running = false;
        CompositionTarget.Rendering -= Rendering;
        _chip.Visibility = Visibility.Collapsed;
    }

    private void Rendering(object? sender, object args)
    {
        long now = Stopwatch.GetTimestamp();
        if (_last == 0)
        {
            _last = _windowStart = _logStart = now;
            return;
        }
        double frameMs = (now - _last) * 1000.0 / Stopwatch.Frequency;
        _last = now;
        _frames++;
        _logFrames++;
        _worst = Math.Max(_worst, frameMs);
        _logWorst = Math.Max(_logWorst, frameMs);

        double elapsed = (now - _windowStart) / (double)Stopwatch.Frequency;
        if (elapsed >= .5)
        {
            double refresh = RefreshRate();
            _label.Text = $"{_frames / elapsed:0} fps · {_worst:0.0} ms max" + (refresh > 0 ? $" · {refresh:0} Hz display" : string.Empty);
            _frames = 0;
            _worst = 0;
            _windowStart = now;
        }

        double logElapsed = (now - _logStart) / (double)Stopwatch.Frequency;
        if (_log is not null && logElapsed >= 1)
        {
            try
            {
                File.AppendAllText(_log, $"{DateTime.Now:HH:mm:ss.fff} {_logFrames / logElapsed:0.0} fps, {_logWorst:0.00} ms max, display {RefreshRate():0} Hz{Environment.NewLine}");
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
            }
            _logFrames = 0;
            _logWorst = 0;
            _logStart = now;
        }
    }

    /// <summary>The refresh rate DWM composes at, from its timing information. Zero if Windows does not say.</summary>
    private static double RefreshRate()
    {
        // DWM_TIMING_INFO is 292 bytes and packed; the refresh rate is an UNSIGNED_RATIO right after cbSize.
        var info = new byte[TimingInfoSize];
        BitConverter.TryWriteBytes(info, TimingInfoSize);
        if (DwmGetCompositionTimingInfo(0, info) != 0)
            return 0;
        uint numerator = BitConverter.ToUInt32(info, 4), denominator = BitConverter.ToUInt32(info, 8);
        return denominator == 0 ? 0 : (double)numerator / denominator;
    }

    [DllImport("dwmapi.dll")]
    private static extern int DwmGetCompositionTimingInfo(nint window, [In, Out] byte[] timingInfo);
}
