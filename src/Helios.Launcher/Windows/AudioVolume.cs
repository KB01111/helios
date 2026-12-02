using System.Runtime.InteropServices;

namespace Helios_Launcher.Windows;

/// <summary>
/// The default playback device's master volume and mute, through Core Audio (IMMDeviceEnumerator, IMMDevice,
/// IAudioEndpointVolume). Calls go through the vtables directly, like <see cref="ShellIcons"/>, so there is no
/// built-in COM marshalling for trimming or Native AOT to trip over. Every call opens and releases the device, so a
/// headset plugged in later is picked up and nothing is held while a game runs.
/// </summary>
internal static unsafe partial class AudioVolume
{
    private static readonly Guid EnumeratorClass = new("bcde0395-e52f-467c-8e3d-c4579291692e");
    private static readonly Guid EnumeratorId = new("a95664d2-9614-4f35-a746-de8db63617e6");
    private static readonly Guid EndpointVolumeId = new("5cdf2c82-841e-4546-9722-0cf74078229a");
    private const uint ClsctxAll = 0x17;
    private const int RenderFlow = 0, MultimediaRole = 1;

    /// <summary>The level from 0 to 1 and whether it is muted, or null when there is no playback device.</summary>
    internal static (float Level, bool Muted)? Read()
    {
        (float, bool)? result = null;
        WithEndpoint(volume =>
        {
            float level;
            int muted;
            var getLevel = (delegate* unmanaged[Stdcall]<nint, float*, int>)(*(nint**)volume)[9];
            var getMute = (delegate* unmanaged[Stdcall]<nint, int*, int>)(*(nint**)volume)[15];
            if (getLevel(volume, &level) == 0 && getMute(volume, &muted) == 0)
                result = (level, muted != 0);
        });
        return result;
    }

    internal static bool SetLevel(float level)
    {
        bool done = false;
        WithEndpoint(volume =>
        {
            var setLevel = (delegate* unmanaged[Stdcall]<nint, float, Guid*, int>)(*(nint**)volume)[7];
            var setMute = (delegate* unmanaged[Stdcall]<nint, int, Guid*, int>)(*(nint**)volume)[14];
            done = setLevel(volume, Math.Clamp(level, 0, 1), null) == 0;
            if (done && level > 0)
                setMute(volume, 0, null); // Raising the level unmutes, as the Windows flyout does.
        });
        return done;
    }

    internal static bool SetMuted(bool muted)
    {
        bool done = false;
        WithEndpoint(volume =>
        {
            var setMute = (delegate* unmanaged[Stdcall]<nint, int, Guid*, int>)(*(nint**)volume)[14];
            done = setMute(volume, muted ? 1 : 0, null) == 0;
        });
        return done;
    }

    private static void WithEndpoint(Action<nint> use)
    {
        nint enumerator = 0, device = 0, volume = 0;
        try
        {
            var classId = EnumeratorClass;
            var enumeratorId = EnumeratorId;
            if (CoCreateInstance(in classId, 0, ClsctxAll, in enumeratorId, out enumerator) != 0 || enumerator == 0)
                return;
            // IMMDeviceEnumerator::GetDefaultAudioEndpoint is slot 4.
            var getDefault = (delegate* unmanaged[Stdcall]<nint, int, int, nint*, int>)(*(nint**)enumerator)[4];
            if (getDefault(enumerator, RenderFlow, MultimediaRole, &device) != 0 || device == 0)
                return;
            // IMMDevice::Activate is slot 3.
            var activate = (delegate* unmanaged[Stdcall]<nint, Guid*, uint, nint, nint*, int>)(*(nint**)device)[3];
            var volumeId = EndpointVolumeId;
            if (activate(device, &volumeId, ClsctxAll, 0, &volume) != 0 || volume == 0)
                return;
            use(volume);
        }
        catch (Exception error) when (error is COMException or InvalidOperationException)
        {
        }
        finally
        {
            if (volume != 0)
                Marshal.Release(volume);
            if (device != 0)
                Marshal.Release(device);
            if (enumerator != 0)
                Marshal.Release(enumerator);
        }
    }

    [LibraryImport("ole32.dll")]
    private static partial int CoCreateInstance(in Guid classId, nint outer, uint context, in Guid interfaceId, out nint instance);
}
