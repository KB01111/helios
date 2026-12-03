using Helios.Library;

namespace Helios.Library.Tests;

public sealed class HeliosModeTests
{
    private const string Helios = "KB01111.HeliosLauncher_abc!App";
    private const string Steam = "Valve.Steam_123!App";

    private static GamingHomeState Home(string? app) => GamingHomeState.From(app, null, Helios);

    [Fact]
    public void EnteringMakesHeliosTheHomeAndRemembersThePreviousOne()
    {
        var change = HeliosModeSession.Enter(Home(Steam), Helios, xboxModeSupported: true, canSetXboxMode: true);
        Assert.Equal(HeliosModeRoute.XboxMode, change.Route);
        Assert.Equal(Helios, change.HomeApp);
        Assert.Equal(new HeliosModeSession(true, HeliosModeRoute.XboxMode, ChangedHome: true, PreviousHome: Steam), change.Saved);
    }

    [Fact]
    public void LeavingPutsThePreviousHomeBack()
    {
        var session = HeliosModeSession.Enter(Home(Steam), Helios, true, true).Saved;
        var leave = session.Leave(Home(Helios), desktopReplacementEnabled: false);
        Assert.Equal(Steam, leave.HomeApp);
        Assert.False(leave.ClearHome);
        Assert.Equal(HeliosModeSession.Off, leave.Saved);
    }

    [Fact]
    public void LeavingDeletesAHomeThatWasNotThereBefore()
    {
        var session = HeliosModeSession.Enter(Home(null), Helios, true, true).Saved;
        var leave = session.Leave(Home(Helios), false);
        Assert.Null(leave.HomeApp);
        Assert.True(leave.ClearHome);
    }

    [Fact]
    public void AnExistingHeliosHomeIsNeverUndone()
    {
        var session = HeliosModeSession.Enter(Home(Helios), Helios, true, true).Saved;
        Assert.False(session.ChangedHome);
        var leave = session.Leave(Home(Helios), false);
        Assert.Null(leave.HomeApp);
        Assert.False(leave.ClearHome);
    }

    [Fact]
    public void AHomePickedInWindowsSettingsSinceStaysPicked()
    {
        var session = HeliosModeSession.Enter(Home(Steam), Helios, true, true).Saved;
        var leave = session.Leave(Home(GamingHomeState.XboxAppId), false);
        Assert.Null(leave.HomeApp);
        Assert.False(leave.ClearHome);
    }

    [Fact]
    public void TheDesktopReplacementKeepsHeliosAsHome()
    {
        var session = HeliosModeSession.Enter(Home(Steam), Helios, true, true).Saved;
        var leave = session.Leave(Home(Helios), desktopReplacementEnabled: true);
        Assert.Null(leave.HomeApp);
        Assert.False(leave.ClearHome);
        Assert.Equal(HeliosModeSession.Off, leave.Saved);
    }

    [Theory]
    [InlineData(false, true)] // Xbox mode does not exist here.
    [InlineData(null, false)] // Windows will not switch.
    [InlineData(true, false)]
    public void WithoutXboxModeHeliosCoversTheScreenAndLeavesTheHomeAlone(bool? supported, bool canSet)
    {
        var change = HeliosModeSession.Enter(Home(Steam), Helios, supported, canSet);
        Assert.Equal(HeliosModeRoute.FullScreen, change.Route);
        Assert.Null(change.HomeApp);
        Assert.False(change.Saved.ChangedHome);
    }

    [Fact]
    public void WithoutPackageIdentityXboxModeWouldOpenAnotherHome()
    {
        Assert.Equal(HeliosModeRoute.FullScreen, HeliosModeSession.ChooseRoute(Home(Steam), null, true, true));
    }

    [Fact]
    public void ALeftoverSessionIsUndoneOnlyOnTheWindowsDesktop()
    {
        var session = HeliosModeSession.Enter(Home(Steam), Helios, true, true).Saved;
        Assert.True(session.IsStale(xboxModeActive: false, launchedAsHome: false));
        Assert.False(session.IsStale(xboxModeActive: true, launchedAsHome: false));
        Assert.False(session.IsStale(xboxModeActive: false, launchedAsHome: true));
        Assert.False(session.IsStale(xboxModeActive: null, launchedAsHome: false)); // Unknown is not proof.
        Assert.False(HeliosModeSession.Off.IsStale(false, false));
    }

    [Fact]
    public void TheSessionSurvivesARoundTripAndRejectsGarbage()
    {
        var session = new HeliosModeSession(true, HeliosModeRoute.XboxMode, true, Steam);
        Assert.Equal(session, HeliosModeSession.FromJson(session.ToJson()));
        Assert.Equal(HeliosModeSession.Off, HeliosModeSession.FromJson("{not json"));
        Assert.Equal(HeliosModeSession.Off, HeliosModeSession.FromJson(new string('x', 5000)));
    }
}
