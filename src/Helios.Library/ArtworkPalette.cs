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
    public static (byte R, byte G, byte B)? Dominant(ReadOnlySpan<byte> bgra, int width, int height) =>
        Palette(bgra, width, height, 1) is [var first, ..] ? first : null;

    /// <summary>
    /// Up to <paramref name="count"/> distinct vivid colors, most prominent first: the dominant hue, then the strongest
    /// hues at least 45 degrees away from every color already picked. A hue needs a fair share of the art (an eighth of
    /// the dominant one) to count, so a few stray pixels never color the light. Empty for neutral art.
    /// </summary>
    public static IReadOnlyList<(byte R, byte G, byte B)> Palette(ReadOnlySpan<byte> bgra, int width, int height, int count = 3)
    {
        if (width <= 0 || height <= 0 || count <= 0 || bgra.Length < width * height * 4)
            return [];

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
            return [];

        // Neighboring buckets count a little, so a hue split across a bucket edge is not penalized.
        Span<double> score = stackalloc double[HueBuckets];
        for (int bucket = 0; bucket < HueBuckets; bucket++)
            score[bucket] = weight[bucket] + .5 * (weight[(bucket + 1) % HueBuckets] + weight[(bucket + HueBuckets - 1) % HueBuckets]);

        var picked = new List<int>(count);
        double first = 0;
        while (picked.Count < count)
        {
            int best = -1;
            double bestScore = 0;
            for (int bucket = 0; bucket < HueBuckets; bucket++)
            {
                if (weight[bucket] <= 0 || score[bucket] <= bestScore || picked.Exists(chosen => HueDistance(chosen, bucket) < MinSeparation))
                    continue;
                bestScore = score[bucket];
                best = bucket;
            }
            if (best < 0 || (picked.Count > 0 && bestScore < first * .125))
                break;
            if (picked.Count == 0)
                first = bestScore;
            picked.Add(best);
        }

        var colors = new List<(byte R, byte G, byte B)>(picked.Count);
        foreach (int bucket in picked)
        {
            double sum = weight[bucket];
            colors.Add(((byte)Math.Round(red[bucket] / sum), (byte)Math.Round(green[bucket] / sum), (byte)Math.Round(blue[bucket] / sum)));
        }
        return colors;
    }

    /// <summary>Picked hues stay at least three buckets (45 degrees) apart.</summary>
    private const int MinSeparation = 3;

    private static int HueDistance(int a, int b)
    {
        int distance = Math.Abs(a - b);
        return Math.Min(distance, HueBuckets - distance);
    }

    /// <summary>
    /// The colors for <paramref name="count"/> pools of aurora light: the art's own hues as glows, then neighbors of the
    /// dominant hue on both sides when the art has fewer hues than that, so even single-color art lights the screen with
    /// a gentle gradient of related colors instead of one flat wash.
    /// </summary>
    public static IReadOnlyList<(byte R, byte G, byte B)> Aurora(IReadOnlyList<(byte R, byte G, byte B)> colors, int count)
    {
        if (colors.Count == 0 || count <= 0)
            return [];
        // A gray accent (Slate) stays gray: toning would push its meaningless hue to full color.
        var glows = colors.Select(color => ToHsl(color.R, color.G, color.B).Saturation < .12 ? color : AuroraTone(color)).ToList();
        var root = glows[0];
        if (glows.Count < 2)
            glows.Add(Shift(root, 32));
        if (glows.Count < 3)
            glows.Add(Shift(root, -38));
        var result = new List<(byte R, byte G, byte B)>(count);
        for (int index = 0; index < count; index++)
        {
            var color = glows[index % glows.Count];
            // Second time round the list, drift the hue a little so repeated pools are related but not identical.
            int round = index / glows.Count;
            result.Add(round == 0 ? color : Shift(color, round % 2 == 1 ? 14 : -14));
        }
        return result;
    }

    /// <summary>
    /// A deep, saturated version of a color for the aurora. Layered light in lighter tones turns into a milky haze that
    /// washes the art out; jewel tones glow in the dark areas and keep the blacks deep.
    /// </summary>
    public static (byte R, byte G, byte B) AuroraTone((byte R, byte G, byte B) color)
    {
        var (hue, saturation, lightness) = ToHsl(color.R, color.G, color.B);
        return FromHsl(hue, Math.Clamp(saturation, .62, .95), Math.Clamp(lightness, .3, .46));
    }

    /// <summary>Rotates a color's hue, keeping its saturation and lightness.</summary>
    public static (byte R, byte G, byte B) Shift((byte R, byte G, byte B) color, double degrees)
    {
        var (hue, saturation, lightness) = ToHsl(color.R, color.G, color.B);
        return FromHsl(((hue + degrees) % 360 + 360) % 360, saturation, lightness);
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
