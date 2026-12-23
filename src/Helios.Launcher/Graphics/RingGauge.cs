using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Path = Microsoft.UI.Xaml.Shapes.Path;

namespace Helios_Launcher.Graphics;

/// <summary>
/// A round gauge for desktop widgets: a faint track, an accent arc from twelve o'clock that glides to each new value,
/// and the value in the middle. Lighter than a chart: two paths and a text block, redrawn only when the value moves.
/// </summary>
internal sealed partial class RingGauge : Grid
{
    private const double SweepMs = 520;

    private readonly double _size;
    private readonly double _thickness;
    private readonly Path _arc;
    private readonly TextBlock _value;
    private readonly double _warnAt;
    private bool _warning;
    // Amber, for a gauge that is nearly full (a disk at 93%, memory under pressure). Readable on navy.
    private static readonly SolidColorBrush WarningBrush = new(Microsoft.UI.ColorHelper.FromArgb(255, 245, 158, 11));
    private DispatcherQueueTimer? _tween;
    private double _shown;
    private double _from;
    private double _target;
    private long _started;

    /// <param name="warnAt">From this fraction up the arc turns amber; above 1 it never does.</param>
    internal RingGauge(double size, double thickness, double valueFontSize, double warnAt = 2)
    {
        _warnAt = warnAt;
        _size = size;
        _thickness = thickness;
        Width = Height = size;
        var track = new Ellipse
        {
            Width = size - thickness,
            Height = size - thickness,
            Stroke = AppResources.Get<Brush>("HeliosChip"),
            StrokeThickness = thickness,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _arc = new Path
        {
            Stroke = AppResources.Get<Brush>("HeliosAccent"),
            StrokeThickness = thickness,
            StrokeStartLineCap = PenLineCap.Round,
            StrokeEndLineCap = PenLineCap.Round,
        };
        _value = new TextBlock
        {
            FontSize = valueFontSize,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Children.Add(track);
        Children.Add(_arc);
        Children.Add(_value);
    }

    /// <summary>Moves the arc to <paramref name="fraction"/> (0 to 1) and shows <paramref name="text"/> inside.</summary>
    internal void Set(double fraction, string text)
    {
        _value.Text = text;
        fraction = double.IsFinite(fraction) ? Math.Clamp(fraction, 0, 1) : 0;
        bool warning = fraction >= _warnAt;
        if (warning != _warning)
        {
            _warning = warning;
            _arc.Stroke = warning ? WarningBrush : AppResources.Get<Brush>("HeliosAccent");
        }
        if (Math.Abs(fraction - _target) < .002 && _tween?.IsRunning != true)
            return;
        _target = fraction;
        if (!Motion.Enabled || !IsLoaded)
        {
            Draw(_shown = fraction);
            return;
        }
        _from = _shown;
        _started = Environment.TickCount64;
        if (_tween is null)
        {
            _tween = DispatcherQueue.CreateTimer();
            _tween.Interval = TimeSpan.FromMilliseconds(16);
            _tween.Tick += (_, _) => Step();
        }
        _tween.Start();
    }

    private void Step()
    {
        double duration = Math.Max(1, SweepMs * Motion.DurationScale);
        double t = Math.Min(1, (Environment.TickCount64 - _started) / duration);
        double eased = 1 - Math.Pow(1 - t, 3); // Ease out: the arc runs, then settles.
        Draw(_shown = _from + (_target - _from) * eased);
        if (t >= 1)
            _tween?.Stop();
    }

    private void Draw(double fraction)
    {
        if (fraction <= .001)
        {
            _arc.Data = null;
            return;
        }
        double radius = (_size - _thickness) / 2;
        var center = new Point(_size / 2, _size / 2);
        // A full circle cannot be one arc segment; stop a hair short so the caps still meet.
        double sweep = Math.Min(fraction, .9995) * 360;
        Point At(double degrees)
        {
            double radians = (degrees - 90) * Math.PI / 180;
            return new Point(center.X + radius * Math.Cos(radians), center.Y + radius * Math.Sin(radians));
        }
        var figure = new PathFigure { StartPoint = At(0), IsClosed = false, IsFilled = false };
        figure.Segments.Add(new ArcSegment
        {
            Point = At(sweep),
            Size = new Size(radius, radius),
            IsLargeArc = sweep > 180,
            SweepDirection = SweepDirection.Clockwise,
        });
        var geometry = new PathGeometry();
        geometry.Figures.Add(figure);
        _arc.Data = geometry;
    }
}
