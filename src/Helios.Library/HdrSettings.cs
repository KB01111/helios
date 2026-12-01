namespace Helios.Library;

/// <summary>Reads the Windows Auto HDR setting and words the HDR state for Settings > Graphics.</summary>
public static class HdrSettings
{
    /// <summary>
    /// Auto HDR from DirectX's per-user settings string, such as <c>SwapEffectUpgradeEnable=1;AutoHDREnable=1;</c>.
    /// The value is a set of flags whose lowest bit is the switch; a missing value means off, the Windows default.
    /// </summary>
    public static bool AutoHdrEnabled(string? directXSettings)
    {
        if (string.IsNullOrWhiteSpace(directXSettings))
            return false;
        foreach (var pair in directXSettings.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            int equals = pair.IndexOf('=');
            if (equals <= 0 || !pair[..equals].Trim().Equals("AutoHDREnable", StringComparison.OrdinalIgnoreCase))
                continue;
            return long.TryParse(pair[(equals + 1)..].Trim(), out long flags) && (flags & 1) == 1;
        }
        return false;
    }

    /// <summary>One or two sentences for Settings, from what the displays support and what is switched on.</summary>
    public static string Describe(bool supported, bool on, bool autoHdr, double sdrWhiteNits, bool switchForGames)
    {
        if (!supported)
            return "This display does not support HDR. Games play in SDR.";
        string state = on
            ? sdrWhiteNits > 0 ? $"HDR is on. Helios and other SDR content show at {Math.Round(sdrWhiteNits)} nits." : "HDR is on."
            : switchForGames ? "HDR is off on the desktop. Helios turns it on while a game runs." : "HDR is off.";
        string auto = autoHdr
            ? " Auto HDR is on, so DirectX 11 and 12 games without HDR of their own also play in HDR" + (on || switchForGames ? "." : " once HDR is on.")
            : " Auto HDR is off in Windows. Turn it on to give DirectX 11 and 12 games without HDR of their own an HDR picture.";
        return state + auto;
    }

    /// <summary>
    /// The black-level correction for SDR content in HDR. Windows decodes SDR with the piecewise sRGB curve in HDR, while
    /// SDR monitors and TVs show gamma 2.2, so in HDR every dark tone comes out lighter (Helios's base color by almost
    /// three times) and a dark interface looks gray and washed out. Feeding Windows sRGB_encode(v^2.2) instead of v makes
    /// the sRGB decode land on gamma 2.2. The compositor cannot look values up in a table, so the curve is two chained
    /// gamma transfers (amplitude times value to the exponent, plus offset), fitted to within 0.6 of an 8-bit level and scaled so white stays white.
    /// </summary>
    public static readonly (double Amplitude, double Exponent, double Offset) BlackLevelFirst = (0.66462, 3.35146, 0.00002);

    /// <inheritdoc cref="BlackLevelFirst"/>
    public static readonly (double Amplitude, double Exponent, double Offset) BlackLevelSecond = (1.18676, 0.26907, -0.06322);

    /// <summary>What the corrected value of one channel (0 to 1) comes out as, exactly as the compositor computes it.</summary>
    public static double CorrectBlackLevel(double value)
    {
        double lifted = Math.Clamp(BlackLevelFirst.Amplitude * Math.Pow(value, BlackLevelFirst.Exponent) + BlackLevelFirst.Offset, 0, 1);
        return Math.Clamp(BlackLevelSecond.Amplitude * Math.Pow(lifted, BlackLevelSecond.Exponent) + BlackLevelSecond.Offset, 0, 1);
    }

    /// <summary>The exact target: the sRGB encoding of gamma 2.2 light, so that the sRGB decode yields gamma 2.2.</summary>
    public static double Gamma22AsSrgb(double value)
    {
        double light = Math.Pow(Math.Clamp(value, 0, 1), 2.2);
        return light <= 0.0031308 ? 12.92 * light : 1.055 * Math.Pow(light, 1 / 2.4) - 0.055;
    }
}
