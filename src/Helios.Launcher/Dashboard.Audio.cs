using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private readonly MenuSoundPlayer _menuSounds = new();

    private void PlayMenuSound(MenuCue cue)
    {
        if (_windowActive && !_closed && !IntroShowing)
            _menuSounds.Play(cue);
    }

    private void MenuGettingFocus(UIElement sender, GettingFocusEventArgs args)
    {
        if (!LaunchShowing && !_controllerInput && MenuSoundPlayer.IsKeyboardMove(args))
            PlayMenuSound(MenuCue.Move);
    }

    private void MenuScrollLoaded(object sender, RoutedEventArgs args)
    {
        var viewer = (ScrollViewer)sender;
        viewer.Loaded -= MenuScrollLoaded;
        MenuSoundPlayer.TrackScroll(viewer, () =>
        {
            if (!LaunchShowing)
                PlayMenuSound(MenuCue.Scroll);
        });
    }
}
