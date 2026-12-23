using Helios.Library;

namespace Helios.Library.Tests;

public sealed class DesktopReplacementTests
{
    private const string Helios = "KB01111.HeliosLauncher_abc!App";
    private const string Steam = "Valve.Steam_123!App";

    private static GamingHomeState Home(string? app, bool? startup) => GamingHomeState.From(app, startup, Helios);

    [Fact]
    public void EnableSelectsHeliosStartsInXboxModeAndRemembersWhatWasThere()
    {
        var change = DesktopReplacement.Enable(Home(Steam, false), Helios, xboxModeSupported: true, signInTaskOn: false);
        Assert.Equal(Helios, change.HomeApp);
        Assert.True(change.StartupToHome);
        Assert.True(change.SignInTask);
        Assert.Equal(new DesktopReplacement(true, Steam, false, EnabledSignInTask: true), change.Saved);
    }

    [Fact]
    public void EnableWithoutXboxModeLeavesTheStartupValueAndUsesTheSignInTask()
    {
        var change = DesktopReplacement.Enable(Home(null, null), Helios, xboxModeSupported: false, signInTaskOn: true);
        Assert.Null(change.StartupToHome);
        Assert.Null(change.SignInTask); // Already on: not ours to turn off later.
        Assert.False(change.Saved.EnabledSignInTask);
    }

    [Fact]
    public void ReEnablingOverHeliosNeverRemembersHeliosAsThePreviousHome()
    {
        var change = DesktopReplacement.Enable(Home(Helios, true), Helios, true, true);
        Assert.Null(change.Saved.PreviousHome);
        // Turning it off then falls back to the Xbox app rather than Helios itself.
        Assert.Equal(GamingHomeState.XboxAppId, change.Saved.Disable(Home(Helios, true)).HomeApp);
    }

    [Fact]
    public void PendingStartupCleanupSurvivesRestartWithoutRewritingTheHome()
    {
        var pending = DesktopReplacement.FromJson(DesktopReplacement.PendingStartupCleanup.ToJson());
        Assert.False(pending.Enabled);
        var retry = pending.Disable(Home(Steam, true));
        Assert.False(retry.SignInTask);
        Assert.Null(retry.HomeApp);
        Assert.Null(retry.StartupToHome);
        Assert.False(retry.ClearHome);
        Assert.False(retry.ClearStartup);
        Assert.Equal(DesktopReplacement.Off, retry.Saved);
    }

    [Fact]
    public void DisableRestoresExactlyThePreviousValues()
    {
        var saved = new DesktopReplacement(true, Steam, PreviousStartup: null, EnabledSignInTask: true);
        var change = saved.Disable(Home(Helios, true));
        Assert.Equal(Steam, change.HomeApp);
        Assert.Null(change.StartupToHome);
        Assert.True(change.ClearStartup);
        Assert.False(change.SignInTask);
        Assert.Equal(DesktopReplacement.Off, change.Saved);
    }

    [Fact]
    public void AnUnsetHomeIsDeletedAgainRatherThanReplacedByTheXboxApp()
    {
        var change = DesktopReplacement.Enable(Home(null, false), Helios, true, true);
        Assert.True(change.Saved.HomeWasUnset);
        var restore = change.Saved.Disable(Home(Helios, true));
        Assert.Null(restore.HomeApp);
        Assert.True(restore.ClearHome);
        Assert.False(restore.StartupToHome);
    }

    [Fact]
    public void AStartupValueLeftAloneWithoutXboxModeIsNotTouchedWhenTurningOff()
    {
        var change = DesktopReplacement.Enable(Home(Steam, true), Helios, xboxModeSupported: false, signInTaskOn: true);
        Assert.False(change.Saved.ChangedStartup);
        var restore = change.Saved.Disable(Home(Helios, true));
        Assert.Equal(Steam, restore.HomeApp);
        Assert.Null(restore.StartupToHome);
        Assert.False(restore.ClearStartup);
    }

    [Fact]
    public void SettingsSavedBeforeTheNewFieldsKeepTheirOldMeaning()
    {
        var saved = DesktopReplacement.FromJson("{\"enabled\":true,\"previousHome\":null,\"previousStartup\":null,\"enabledSignInTask\":false}");
        Assert.True(saved.Enabled);
        Assert.False(saved.HomeWasUnset);
        Assert.True(saved.ChangedStartup);
    }

    [Fact]
    public void DisableLeavesChoicesMadeInWindowsSettingsAlone()
    {
        var saved = new DesktopReplacement(true, Steam, false, EnabledSignInTask: false);
        var change = saved.Disable(Home(GamingHomeState.XboxAppId, true));
        Assert.Null(change.HomeApp);
        Assert.Null(change.StartupToHome);
        Assert.False(change.ClearStartup);
        Assert.Null(change.SignInTask);
    }

    [Theory]
    [InlineData(false, Helios, true, true, true, ReplacementStatus.Off)]
    [InlineData(true, Helios, true, true, true, ReplacementStatus.Active)]
    [InlineData(true, Helios, true, false, true, ReplacementStatus.NextSignIn)]
    [InlineData(true, Helios, true, null, null, ReplacementStatus.NextSignIn)]
    [InlineData(true, Steam, true, true, true, ReplacementStatus.Overridden)]
    [InlineData(true, Helios, false, false, true, ReplacementStatus.Overridden)]
    [InlineData(true, Helios, null, false, false, ReplacementStatus.SignInTaskOnly)]
    public void StatusReadsTheSwitchAgainstWindows(bool enabled, string home, bool? startup, bool? active, bool? supported, ReplacementStatus expected)
    {
        var saved = enabled ? new DesktopReplacement(true) : DesktopReplacement.Off;
        var status = saved.Status(Home(home, startup), active, supported);
        Assert.Equal(expected, status);
        Assert.False(string.IsNullOrWhiteSpace(DesktopReplacement.Describe(status)));
    }

    [Fact]
    public void OnlyASignInThatLandedOnTheDesktopAsksForXboxMode()
    {
        var on = new DesktopReplacement(true);
        var signIn = LaunchRequest.Parse("StartupTask", null);
        var taken = Home(Helios, true);
        Assert.True(on.ShouldEnterXboxMode(signIn, taken, xboxModeActive: false, canSetXboxMode: true));
        Assert.False(on.ShouldEnterXboxMode(LaunchRequest.Default, taken, false, true));
        Assert.False(on.ShouldEnterXboxMode(signIn, taken, true, true));
        Assert.False(on.ShouldEnterXboxMode(signIn, taken, null, true));
        Assert.False(on.ShouldEnterXboxMode(signIn, taken, false, false));
        Assert.False(DesktopReplacement.Off.ShouldEnterXboxMode(signIn, taken, false, true));
        // A home or startup value changed in Windows Settings since is respected.
        Assert.False(on.ShouldEnterXboxMode(signIn, Home(Steam, true), false, true));
        Assert.False(on.ShouldEnterXboxMode(signIn, Home(Helios, false), false, true));
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("[]")]
    [InlineData("{\"enabled\":\"yes\"}")]
    public void MalformedSettingsMeanOff(string? json) => Assert.Equal(DesktopReplacement.Off, DesktopReplacement.FromJson(json));

    [Fact]
    public void RoundTripsThroughJson()
    {
        var saved = new DesktopReplacement(true, Steam, false, true);
        Assert.Equal(saved, DesktopReplacement.FromJson(saved.ToJson()));
    }
}
