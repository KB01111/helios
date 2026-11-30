namespace Helios.Library;

/// <summary>
/// Picks the color that defines a piece of game art, for Helios's ambient lighting. Works on a small BGRA thumbnail
/// (48 by 48 is plenty) so it stays cheap enough to run on every focus change.
/// </summary>
public static class ArtworkPalette
{
    private const int HueBuckets = 24;

    /// <summary>
    /// The most prominent vivid color, or null when the art is essentially gray, black or white. Pixels are weighted by
    /// saturation, so a small bright logo does not win over a large colored scene, and dark letterboxing never counts.
    /// </summary>
    public static (byte R, byte G, byte B)? Dominant(ReadOnlySpan<byte> bgra, int width, int height)
    {
        if (width <= 0 || height <= 0 || bgra.Length < width * height * 4)
            return null;

        Span<double> weight = stackalloc double[HueBuckets];
        Span<double> red = stackalloc double[HueBuckets];
        Span<double> green = stackalloc double[HueBuckets];
        Span<double> blue = stackalloc double[HueBuckets];
        double total = 0;
        int counted = 0;

        for (int index = 0; index < width * height * 4; index += 4)
        {
            byte b = bgra[index], g = bgra[index + 1], r = bgra[index + 2], a = bgra[index + 3];
            if (a < 128)
                continue;
            counted++;
            var (hue, saturation, lightness) = ToHsl(r, g, b);
            if (lightness < .08 || lightness > .94 || saturation < .12)
                continue;
            // Mid-lightness, saturated pixels carry the mood of the art; near-black and pastel ones carry little.
            double w = saturation * (1 - Math.Abs(lightness - .5) * 1.4);
            if (w <= 0)
                continue;
            int bucket = (int)(hue / 360 * HueBuckets) % HueBuckets;
            weight[bucket] += w;
            red[bucket] += r * w;
            green[bucket] += g * w;
            blue[bucket] += b * w;
            total += w;
        }

        // Fewer than about 3% vivid pixels: treat the art as neutral and let the theme accent light the screen.
        if (counted == 0 || total < counted * .03)
            return null;

        int best = 0;
        double bestWeight = 0;
        for (int bucket = 0; bucket < HueBuckets; bucket++)
        {
            // Neighboring buckets count a little, so a hue split across a bucket edge is not penalized.
            double score = weight[bucket] + .5 * (weight[(bucket + 1) % HueBuckets] + weight[(bucket + HueBuckets - 1) % HueBuckets]);
            if (score > bestWeight)
            {
                bestWeight = score;
                best = bucket;
            }
        }
        double sum = weight[best];
        return ((byte)Math.Round(red[best] / sum), (byte)Math.Round(green[best] / sum), (byte)Math.Round(blue[best] / sum));
    }

    /// <summary>
    /// Turns a dominant color into a glow that reads well on Helios's dark base: never muddy, never neon.
    /// </summary>
    public static (byte R, byte G, byte B) Glow((byte R, byte G, byte B) color)
    {
        var (hue, saturation, lightness) = ToHsl(color.R, color.G, color.B);
        return FromHsl(hue, Math.Clamp(saturation, .45, .85), Math.Clamp(lightness, .42, .6));
    }

    internal static (double Hue, double Saturation, double Lightness) ToHsl(byte red, byte green, byte blue)
    {
        double r = red / 255.0, g = green / 255.0, b = blue / 255.0;
        double max = Math.Max(r, Math.Max(g, b)), min = Math.Min(r, Math.Min(g, b));
        double lightness = (max + min) / 2;
        double delta = max - min;
        if (delta < 1e-9)
            return (0, 0, lightness);
        double saturation = delta / (1 - Math.Abs(2 * lightness - 1));
        double hue = max == r ? 60 * (((g - b) / delta) % 6)
            : max == g ? 60 * ((b - r) / delta + 2)
            : 60 * ((r - g) / delta + 4);
        if (hue < 0)
            hue += 360;
        return (hue, Math.Clamp(saturation, 0, 1), lightness);
    }

    internal static (byte R, byte G, byte B) FromHsl(double hue, double saturation, double lightness)
    {
        double chroma = (1 - Math.Abs(2 * lightness - 1)) * saturation;
        double x = chroma * (1 - Math.Abs(hue / 60 % 2 - 1));
        double m = lightness - chroma / 2;
        var (r, g, b) = (hue % 360) switch
        {
            < 60 => (chroma, x, 0.0),
            < 120 => (x, chroma, 0.0),
            < 180 => (0.0, chroma, x),
            < 240 => (0.0, x, chroma),
            < 300 => (x, 0.0, chroma),
            _ => (chroma, 0.0, x),
        };
        return (ToByte(r + m), ToByte(g + m), ToByte(b + m));

        static byte ToByte(double value) => (byte)Math.Round(Math.Clamp(value, 0, 1) * 255);
    }
}
