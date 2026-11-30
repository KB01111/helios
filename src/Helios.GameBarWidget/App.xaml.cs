using Microsoft.Gaming.XboxGameBar;
using Windows.ApplicationModel.Activation;
using Windows.UI.Xaml;
using Windows.UI.Xaml.Controls;

namespace Helios.GameBarWidget;

sealed partial class App : Application
{
    private XboxGameBarWidget _widget;

    public App() => InitializeComponent();

    protected override void OnActivated(IActivatedEventArgs args)
    {
        if (args is not IProtocolActivatedEventArgs protocol || protocol.Uri.Scheme != "ms-gamebarwidget"
            || args is not XboxGameBarWidgetActivatedEventArgs { AppExtensionId: "HeliosHome", IsLaunchActivation: true } activation)
            return;

        var window = Window.Current;
        var frame = new Frame();
        window.Content = frame;
        _widget = new XboxGameBarWidget(activation, window.CoreWindow, frame);
        window.Closed += (_, _) => _widget = null;
        frame.Navigate(typeof(HomePage), _widget);
        window.Activate();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        Window.Current.Content = new TextBlock
        {
            Text = "Open Game Bar with Win+G and choose Helios Home from the widget menu.",
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(20),
        };
        Window.Current.Activate();
    }
}
