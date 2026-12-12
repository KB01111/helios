using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ProductivityAppsTests
{
    [Theory]
    [InlineData("T3 Code", "t3code")]
    [InlineData("T3 Code (Beta)", "t3code")]
    [InlineData("Visual Studio Code", "vscode")]
    [InlineData("Visual Studio Code - Insiders", "vscode")]
    [InlineData("Visual Studio 2026", "visualstudio")]
    [InlineData("Antigravity", "antigravity")]
    [InlineData("OpenCode", "opencode")]
    [InlineData("Claude", "claude")]
    [InlineData("Claude Code", "claude-code")]
    [InlineData("Devin", "windsurf")]
    [InlineData("Terminal", "terminal")]
    [InlineData("Zen", "zen")]
    [InlineData("Notepad++", "notepadplusplus")]
    [InlineData("Outlook (new)", "outlook")]
    public void RecognizesWorkApps(string name, string key) => Assert.Equal(key, ProductivityApps.Match(name)?.Key);

    [Theory]
    [InlineData("Zen Private Browsing")]
    [InlineData("Uninstall T3 Code")]
    [InlineData("Visual Studio Installer")]
    [InlineData("T3 Codex")]
    [InlineData("Steam")]
    [InlineData("")]
    [InlineData(null)]
    public void IgnoresEverythingElse(string? name) => Assert.Null(ProductivityApps.Match(name));

    [Fact]
    public void T3CodeLeadsTheShelfAndHandAddedAppsFollowSuggestions()
    {
        Assert.Equal(0, ProductivityApps.Rank("app:t3code"));
        Assert.True(ProductivityApps.Rank("app:vscode") < ProductivityApps.Rank("app:spotify"));
        Assert.Equal(int.MaxValue, ProductivityApps.Rank("app:user:ABC"));
        Assert.Equal(int.MaxValue, ProductivityApps.Rank("steam:42"));
    }

    [Fact]
    public void PrefersTheExactShortcutName()
    {
        Assert.True(ProductivityApps.Prefer("Visual Studio Code", "Visual Studio Code - Insiders"));
        Assert.False(ProductivityApps.Prefer("T3 Code (Beta) Nightly", "T3 Code (Beta)"));
    }

    [Theory]
    [InlineData(@"C:\Users\p\AppData\Local\Programs\t3code\T3 Code (Beta).exe", true)]
    [InlineData(@"C:\Program Files\Microsoft VS Code\Code.exe", true)]
    [InlineData(@"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", true)]
    [InlineData(@"D:\Games\Hollow\hollow.exe", false)]
    [InlineData(null, false)]
    public void KnowsWorkAppProcesses(string? path, bool known) => Assert.Equal(known, ProductivityApps.IsKnownProcess(path));

    [Theory]
    [InlineData(@"C:\Users\p\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\T3 Code (Beta).lnk", true)]
    [InlineData("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", true)]
    [InlineData(@"C:\Tools\script.cmd", false)]
    [InlineData("terminal:codex", true)]
    [InlineData("terminal:claude & calc", false)]
    [InlineData("terminal:cmd", false)]
    [InlineData("ms-settings:display", false)]
    public void AppTargetsArePathsOrPackageIdentities(string target, bool valid) =>
        Assert.Equal(valid, GameEntry.IsValidTarget(GameSource.App, target));
}

public sealed class AppViewsTests
{
    private static readonly GameEntry Game = new("steam:1", "Alpha", GameSource.Steam, "1", IsFavorite: true);
    private static readonly GameEntry T3 = new("app:t3code", "T3 Code (Beta)", GameSource.App, @"C:\A\T3 Code (Beta).lnk");
    private static readonly GameEntry Code = new("app:vscode", "Visual Studio Code", GameSource.App, @"C:\A\Code.lnk", IsFavorite: true);
    private static readonly GameEntry Spotify = new("app:spotify", "Spotify", GameSource.App, @"C:\A\Spotify.lnk",
        LastLaunch: DateTimeOffset.Parse("2026-11-29T10:00:00Z"));
    private static readonly GameEntry Mine = new("app:user:X", "Blender", GameSource.App, @"C:\A\Blender.lnk");
    private static readonly GameEntry Gone = new("app:zed", "Zed", GameSource.App, @"C:\A\Zed.lnk", IsAvailable: false);

    [Fact]
    public void AppsStayOffTheGameShelves()
    {
        GameEntry[] all = [Game, T3, Code, Spotify];
        Assert.Equal(["Alpha"], LibraryViews.HomeShelf(all).Select(entry => entry.Title));
        Assert.Equal(["Alpha"], LibraryViews.Favorites(all).Select(entry => entry.Title));
        Assert.Equal(["Alpha"], LibraryViews.Filter(all, null, LibraryFilter.All).Select(entry => entry.Title));
        Assert.Equal(3, LibraryViews.Filter(all, null, LibraryFilter.Apps).Count);
    }

    [Fact]
    public void AppsShelfPutsRecentThenSuggestedThenHandAdded()
    {
        var shelf = LibraryViews.Apps([Mine, Code, Gone, T3, Spotify, Game]);
        Assert.Equal(["Spotify", "T3 Code (Beta)", "Visual Studio Code", "Blender"], shelf.Select(entry => entry.Title));
    }

    [Fact]
    public void CodingActionUsesT3UntilAnInstalledOverrideIsChosen()
    {
        var installed = ProductivityApps.InstalledCodingApps([Code, Spotify, Game, T3, Gone]);

        Assert.Equal([T3, Code], installed);
        Assert.Equal(T3, ProductivityApps.ResolveCodingApp(installed, null));
        Assert.Equal(Code, ProductivityApps.ResolveCodingApp(installed, Code.Id));
        Assert.Equal(T3, ProductivityApps.ResolveCodingApp(installed, Gone.Id));
        Assert.Equal(Code, ProductivityApps.ResolveCodingApp([Code], null));
        Assert.Null(ProductivityApps.ResolveCodingApp([], null));
    }

    [Fact]
    public void ScansKeepHandAddedAppsAvailable()
    {
        using var directory = new TempDirectory();
        var store = new LibraryStore(Path.Combine(directory.Path, "library.db"));
        store.AddPinnedGame(Mine);
        store.ApplyScan(GameSource.App, [T3], complete: true);
        store.ApplyScan(GameSource.App, [], complete: true);
        var apps = store.ReadGames().ToDictionary(entry => entry.Id);
        Assert.True(apps[Mine.Id].IsAvailable);
        Assert.True(apps[Mine.Id].IsPinned);
        Assert.False(apps[T3.Id].IsAvailable);
        Assert.Throws<ArgumentException>(() => store.AddPinnedGame(Game));
    }

    private sealed class TempDirectory : IDisposable
    {
        public string Path { get; } = Directory.CreateTempSubdirectory("helios-apps-").FullName;

        public void Dispose()
        {
            Microsoft.Data.Sqlite.SqliteConnection.ClearAllPools();
            try
            {
                Directory.Delete(Path, recursive: true);
            }
            catch (IOException)
            {
            }
        }
    }
}

public sealed class SwitcherTests
{
    private static WindowFacts Window(string title = "T3 Code", bool visible = true, bool cloaked = false, bool slot = true,
        bool tool = false, bool app = false, bool noActivate = false, string? className = "Chrome_WidgetWin_1") =>
        new(visible, cloaked, slot, tool, app, noActivate, title, className);

    [Fact]
    public void ListsTheWindowsAltTabWould()
    {
        Assert.True(SwitcherPolicy.IsCandidate(Window()));
        Assert.False(SwitcherPolicy.IsCandidate(Window(visible: false)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(cloaked: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(slot: false)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(title: " ")));
        Assert.False(SwitcherPolicy.IsCandidate(Window(tool: true)));
        Assert.True(SwitcherPolicy.IsCandidate(Window(tool: true, app: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(noActivate: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(title: "Program Manager", className: "Progman")));
    }

    [Fact]
    public void OpensOnThePreviousWindowLikeAltTab()
    {
        Assert.Equal(1, SwitcherPolicy.InitialSelection(4, frontIsListed: true));
        Assert.Equal(0, SwitcherPolicy.InitialSelection(4, frontIsListed: false));
        Assert.Equal(0, SwitcherPolicy.InitialSelection(1, frontIsListed: true));
    }

    [Fact]
    public void SmallSetsSitOnAnArcAndLargeSetsFillTheCircle()
    {
        Assert.Equal(72, RingLayout.Step(2));
        Assert.Equal(60, RingLayout.Step(6));
        Assert.False(RingLayout.IsFullCircle(3));
        Assert.True(RingLayout.IsFullCircle(8));
        Assert.Equal(2, RingLayout.Wrap(-1, 3));
        Assert.Equal(0, RingLayout.Wrap(3, 3));
    }

    [Fact]
    public void TheRingTurnsTheShortWayAcrossTheSeam()
    {
        // Eight apps, 45 degrees apart: from the last back to the first keeps turning forward.
        Assert.Equal(360, RingLayout.Target(315, 0, 8, direction: 1));
        Assert.Equal(-45, RingLayout.Target(0, 7, 8, direction: -1));
        Assert.Equal(720 + 90, RingLayout.Target(720 + 45, 2, 8, direction: 1));
        // Exactly opposite follows the push.
        Assert.Equal(-180, RingLayout.Target(0, 3, 6, direction: -1));
        Assert.Equal(180, RingLayout.Target(0, 3, 6, direction: 1));
        // An arc has no seam: it turns back.
        Assert.Equal(0, RingLayout.Target(144, 0, 3, direction: 1));
    }

    [Fact]
    public void EmphasisPeaksAtTheTopAndFallsOffQuickly()
    {
        Assert.Equal(1.28f, RingLayout.MaxScale, 3);
        Assert.Equal(0.80f, RingLayout.MinScale, 3);
        Assert.Equal(0.50f, RingLayout.MinOpacity, 3);
        Assert.Equal(RingLayout.MaxScale, RingLayout.ScaleAt(0), 3);
        Assert.Equal(RingLayout.MinScale, RingLayout.ScaleAt(180), 3);
        Assert.Equal(RingLayout.ScaleAt(40), RingLayout.ScaleAt(-40), 4);
        Assert.Equal(RingLayout.ScaleAt(10), RingLayout.ScaleAt(370), 4);
        Assert.True(RingLayout.OpacityAt(90) < .55f);
        Assert.Equal(1, RingLayout.OpacityAt(0), 3);
    }

    [Theory]
    [InlineData(853, 533, 1)]
    [InlineData(853, 533, 3)]
    [InlineData(853, 533, 8)]
    [InlineData(853, 533, 12)]
    [InlineData(1280, 800, 5)]
    [InlineData(1280, 800, 12)]
    [InlineData(1920, 1080, 3)]
    [InlineData(1920, 1080, 6)]
    [InlineData(1920, 1080, 12)]
    [InlineData(3840, 2160, 6)]
    [InlineData(3840, 2160, 12)]
    public void TheRingFitsTheScreenAndThePreviewFitsTheRing(double width, double height, int count)
    {
        var metrics = RingLayout.Measure(width, height, count);
        Assert.InRange(metrics.Radius, 100f, 126f);
        Assert.InRange(metrics.IconSize, 44f, 52f);

        float extent = 2 * metrics.Radius + metrics.IconSize * RingLayout.MaxScale;
        Assert.True(extent <= Math.Min(width, height), $"ring {extent} exceeds {Math.Min(width, height)}");
        Assert.True(extent <= 360f, $"compact ring diameter {extent} exceeds 360 DIPs");

        float spacing = 2 * metrics.Radius * MathF.Sin(MathF.PI / Math.Max(count, RingLayout.FullCircleCount));
        Assert.True(metrics.IconSize * 1.25f <= spacing, $"icons would touch ({metrics.IconSize * 1.25f} > {spacing})");

        float halfDiagonal = MathF.Sqrt(metrics.PreviewWidth * metrics.PreviewWidth + metrics.PreviewHeight * metrics.PreviewHeight) / 2;
        Assert.True(halfDiagonal + metrics.IconSize * RingLayout.MaxScale / 2 <= metrics.Radius, "preview overlaps the icons");
        Assert.True(metrics.PreviewWidth > 120f, $"preview {metrics.PreviewWidth} too small");
        Assert.InRange(metrics.PreviewWidth, 124f, 152f);
        Assert.Equal(metrics.PreviewWidth * 9f / 16f, metrics.PreviewHeight, 3);
    }

    [Theory]
    [InlineData(13)]
    [InlineData(16)]
    public void RingKeepsIconsSeparatedBeyondMaxItems(int count)
    {
        var metrics = RingLayout.Measure(1920, 1080, count);
        float spacing = 2 * metrics.Radius * MathF.Sin(MathF.PI / Math.Max(count, RingLayout.FullCircleCount));
        Assert.True(metrics.IconSize * 1.25f <= spacing, $"icons overlap at count={count}");
        float halfDiagonal = MathF.Sqrt(metrics.PreviewWidth * metrics.PreviewWidth + metrics.PreviewHeight * metrics.PreviewHeight) / 2;
        Assert.True(halfDiagonal + metrics.IconSize * RingLayout.MaxScale / 2 <= metrics.Radius);
    }

    [Theory]
    [InlineData(8, 1280, 400)]
    [InlineData(12, 960, 360)]
    public void WindowLayoutShrinksToFitAShortMonitor(int count, double monitorW, double monitorH)
    {
        var layout = RingLayout.WindowLayout(count, monitorW, monitorH);

        Assert.True(layout.WindowHeight <= monitorH - 2 * RingLayout.EdgeMarginDip,
            $"window {layout.WindowHeight} exceeds {monitorH} minus margins");
        Assert.True(layout.Ring.Radius + layout.Ring.IconSize * RingLayout.MaxScale / 2 <= layout.PlateRadius);
    }

    [Theory]
    [InlineData(600, 1.5, 84)]
    [InlineData(540, 2.0, 96)]
    public void CenteredRingFitsTheWorkAreaWithAMeasuredCaption(int workAreaHeight, double scale, double captionHeight)
    {
        var bounds = new PixelRect(-1600, 80, 1600, workAreaHeight);
        var layout = RingLayout.WindowLayout(12, bounds.Width / scale, bounds.Height / scale, captionHeight);
        var rect = SwitcherPlacement.PlaceNearCursor(null, bounds, scale, layout, centerInBounds: true);
        var margin = (int)Math.Round(RingLayout.EdgeMarginDip * scale);

        Assert.Equal(captionHeight, layout.CaptionHeight);
        Assert.True(layout.WindowHeight <= bounds.Height / scale - 2 * RingLayout.EdgeMarginDip);
        Assert.True(layout.CaptionTop > layout.WheelCenterY + layout.PlateRadius);
        Assert.True(layout.CaptionTop + captionHeight < layout.WindowHeight);
        Assert.True(layout.Ring.Radius + layout.Ring.IconSize * RingLayout.MaxScale / 2 < layout.PlateRadius);
        Assert.InRange(rect.Y, bounds.Y + margin, bounds.Y + bounds.Height - margin - rect.Height);
    }

    [Fact]
    public void CompactRingScalesGentlyWithItemCount()
    {
        var few = RingLayout.Measure(1920, 1080, 3);
        var mid = RingLayout.Measure(1920, 1080, 8);
        var many = RingLayout.Measure(1920, 1080, 12);
        Assert.True(few.Radius < mid.Radius && mid.Radius < many.Radius);
    }

    [Theory]
    [InlineData(1, 853, 533)]
    [InlineData(3, 853, 533)]
    [InlineData(12, 853, 533)]
    [InlineData(6, 1280, 800)]
    [InlineData(6, 1920, 1080)]
    [InlineData(12, 1920, 1080)]
    [InlineData(12, 3840, 2160)]
    public void WindowLayoutFitsWheelPlatePaddingAndCaption(int count, double monitorW, double monitorH)
    {
        var layout = RingLayout.WindowLayout(count, monitorW, monitorH);
        double outerIconRadius = layout.Ring.Radius + layout.Ring.IconSize * RingLayout.MaxScale / 2.0;

        Assert.InRange(layout.WindowWidth, 360.0, 410.0);
        Assert.InRange(layout.WindowHeight, 410.0, 470.0);
        Assert.Equal(layout.WindowWidth / 2.0, layout.WheelCenterX, 3);

        // Glass plate encloses expanded icons and fits cleanly inside the floating window with glow/zoom pad.
        Assert.True(layout.PlateRadius > outerIconRadius);
        Assert.True(layout.WheelCenterX - outerIconRadius >= 36.0);
        Assert.True(layout.WheelCenterY - outerIconRadius >= 36.0);
        Assert.True(layout.WheelCenterX - layout.PlateRadius >= 20.0);
        Assert.True(layout.WheelCenterY - layout.PlateRadius >= 20.0);
        Assert.True(layout.WheelCenterX + layout.PlateRadius <= layout.WindowWidth - 20.0);

        // Caption pill sits cleanly below the glass plate without overlapping the wheel or clipping the bottom.
        double plateBottom = layout.WheelCenterY + layout.PlateRadius;
        Assert.InRange(layout.CaptionTop - plateBottom, 10.0, 14.0);
        Assert.InRange(layout.CaptionHeight, 56.0, 64.0);
        Assert.True(layout.CaptionTop + layout.CaptionHeight < layout.WindowHeight);
    }

    [Fact]
    public void PlaceNearCursorCentersWheelHubDirectlyOnCursor()
    {
        var layout = RingLayout.WindowLayout(6, 1920, 1080);
        var bounds = new PixelRect(0, 0, 1920, 1040);
        var cursor = new PixelPoint(960, 520);

        var rect = SwitcherPlacement.PlaceNearCursor(cursor, bounds, dpiScale: 1.0, layout, centerInBounds: false);

        Assert.Equal((int)Math.Round(layout.WindowWidth), rect.Width);
        Assert.Equal((int)Math.Round(layout.WindowHeight), rect.Height);
        Assert.Equal(cursor.X, rect.X + (int)Math.Round(layout.WheelCenterX));
        Assert.Equal(cursor.Y, rect.Y + (int)Math.Round(layout.WheelCenterY));
    }

    [Theory]
    [InlineData(0, 0)]             // Top-left corner
    [InlineData(1919, 0)]          // Top-right corner
    [InlineData(0, 1039)]          // Bottom-left corner
    [InlineData(1919, 1039)]       // Bottom-right corner
    [InlineData(5, 500)]           // Left edge
    [InlineData(1915, 500)]        // Right edge
    [InlineData(960, 2)]           // Top edge
    [InlineData(960, 1035)]        // Bottom edge
    public void PlaceNearCursorClampsStrictlyInsideAllEdges(int cursorX, int cursorY)
    {
        var layout = RingLayout.WindowLayout(8, 1920, 1080);
        var bounds = new PixelRect(0, 0, 1920, 1040);
        const int margin = 16;

        var rect = SwitcherPlacement.PlaceNearCursor(new PixelPoint(cursorX, cursorY), bounds, dpiScale: 1.0, layout, centerInBounds: false, edgeMarginDip: margin);

        Assert.True(rect.X >= bounds.X + margin);
        Assert.True(rect.Y >= bounds.Y + margin);
        Assert.True(rect.X + rect.Width <= bounds.X + bounds.Width - margin);
        Assert.True(rect.Y + rect.Height <= bounds.Y + bounds.Height - margin);
    }

    [Theory]
    [InlineData(-1920, 0, 1920, 1040, -1000, 500, false)]      // Left secondary monitor, hub on cursor
    [InlineData(-1920, 0, 1920, 1040, -1918, 10, true)]        // Left secondary monitor, top-left clamp
    [InlineData(-1920, 0, 1920, 1040, -2, 1030, true)]         // Left secondary monitor, bottom-right clamp (never crosses 0 into primary)
    [InlineData(0, -1080, 1920, 1080, 960, -540, false)]       // Top secondary monitor, hub on cursor
    [InlineData(0, -1080, 1920, 1080, 10, -1075, true)]        // Top secondary monitor, top-left clamp
    [InlineData(-2560, -1440, 2560, 1440, -20, -10, true)]     // Top-left secondary monitor, bottom-right clamp
    public void PlaceNearCursorHandlesNegativeMultiMonitorCoordinates(
        int bx, int by, int bw, int bh, int cx, int cy, bool clamped)
    {
        var layout = RingLayout.WindowLayout(6, bw, bh);
        var bounds = new PixelRect(bx, by, bw, bh);
        const int margin = 16;

        var rect = SwitcherPlacement.PlaceNearCursor(new PixelPoint(cx, cy), bounds, dpiScale: 1.0, layout, centerInBounds: false, edgeMarginDip: margin);

        Assert.True(rect.X >= bounds.X + margin);
        Assert.True(rect.Y >= bounds.Y + margin);
        Assert.True(rect.X + rect.Width <= bounds.X + bounds.Width - margin);
        Assert.True(rect.Y + rect.Height <= bounds.Y + bounds.Height - margin);
        if (!clamped)
        {
            Assert.Equal(cx, rect.X + (int)Math.Round(layout.WheelCenterX));
            Assert.Equal(cy, rect.Y + (int)Math.Round(layout.WheelCenterY));
        }
    }

    [Theory]
    [InlineData(1.25, 2400, 1350)]
    [InlineData(1.5, 2880, 1620)]
    [InlineData(2.0, 3840, 2160)]
    public void PlaceNearCursorScalesSizeHubAndMarginByDpi(double dpiScale, int boundsW, int boundsH)
    {
        var layout = RingLayout.WindowLayout(10, boundsW / dpiScale, boundsH / dpiScale);
        var bounds = new PixelRect(0, 0, boundsW, boundsH);
        const int marginDip = 16;
        int expectedMarginPx = (int)Math.Round(marginDip * dpiScale);

        // Center cursor: hub lands directly on physical cursor.
        var midCursor = new PixelPoint(boundsW / 2, boundsH / 2);
        var centered = SwitcherPlacement.PlaceNearCursor(midCursor, bounds, dpiScale, layout, centerInBounds: false, edgeMarginDip: marginDip);
        Assert.Equal((int)Math.Round(layout.WindowWidth * dpiScale), centered.Width);
        Assert.Equal((int)Math.Round(layout.WindowHeight * dpiScale), centered.Height);
        Assert.Equal(midCursor.X, centered.X + (int)Math.Round(layout.WheelCenterX * dpiScale));
        Assert.Equal(midCursor.Y, centered.Y + (int)Math.Round(layout.WheelCenterY * dpiScale));

        // Edge cursor: clamped by scaled physical margin.
        var corner = SwitcherPlacement.PlaceNearCursor(new PixelPoint(boundsW, boundsH), bounds, dpiScale, layout, centerInBounds: false, edgeMarginDip: marginDip);
        Assert.Equal(boundsW - expectedMarginPx - corner.Width, corner.X);
        Assert.Equal(boundsH - expectedMarginPx - corner.Height, corner.Y);
    }

    [Fact]
    public void PlaceNearCursorCentersWhenRequestedOrCursorMissing()
    {
        var layout = RingLayout.WindowLayout(6, 1920, 1080);
        var bounds = new PixelRect(100, 50, 1820, 990);

        var forcedCenter = SwitcherPlacement.PlaceNearCursor(new PixelPoint(120, 70), bounds, dpiScale: 1.0, layout, centerInBounds: true);
        var nullCursor = SwitcherPlacement.PlaceNearCursor(null, bounds, dpiScale: 1.0, layout, centerInBounds: false);

        int expectedX = bounds.X + (bounds.Width - forcedCenter.Width) / 2;
        int expectedY = bounds.Y + (bounds.Height - forcedCenter.Height) / 2;
        Assert.Equal(expectedX, forcedCenter.X);
        Assert.Equal(expectedY, forcedCenter.Y);
        Assert.Equal(forcedCenter, nullCursor);
    }

    [Theory]
    [InlineData(390, 450)] // Smaller than window + 2*margin, larger than window
    [InlineData(300, 320)] // Smaller than window itself
    public void PlaceNearCursorHandlesSmallAndUltraSmallBoundsWithoutThrowing(int boundsW, int boundsH)
    {
        var layout = RingLayout.WindowLayout(6, 1920, 1080);
        var bounds = new PixelRect(20, 10, boundsW, boundsH);

        var rect = SwitcherPlacement.PlaceNearCursor(new PixelPoint(25, 15), bounds, dpiScale: 1.0, layout, centerInBounds: false, edgeMarginDip: 16);

        Assert.Equal(bounds.X + (bounds.Width - rect.Width) / 2, rect.X);
        Assert.Equal(bounds.Y + (bounds.Height - rect.Height) / 2, rect.Y);
        if (rect.Width <= bounds.Width)
        {
            Assert.True(rect.X >= bounds.X);
            Assert.True(rect.X + rect.Width <= bounds.X + bounds.Width);
        }
        if (rect.Height <= bounds.Height)
        {
            Assert.True(rect.Y >= bounds.Y);
            Assert.True(rect.Y + rect.Height <= bounds.Y + bounds.Height);
        }
    }

    [Fact]
    public void PlaceNearCursorGuardsNonPositiveDpiScale()
    {
        var layout = RingLayout.WindowLayout(4, 1920, 1080);
        var bounds = new PixelRect(0, 0, 1920, 1080);

        var zeroScale = SwitcherPlacement.PlaceNearCursor(new PixelPoint(960, 540), bounds, dpiScale: 0, layout, centerInBounds: false);
        var oneScale = SwitcherPlacement.PlaceNearCursor(new PixelPoint(960, 540), bounds, dpiScale: 1.0, layout, centerInBounds: false);
        Assert.Equal(oneScale, zeroScale);
    }
}

public sealed class XboxModeRouteTests
{
    [Fact]
    public void DesktopAppsInXboxModeOpenTheSwitcher()
    {
        var editor = new ForegroundApp(false, @"C:\Programs\t3code\T3 Code (Beta).exe", CoversMonitor: true, IsKnownApp: true);
        Assert.Equal(OverlayRoute.App, OverlayPolicy.Route(editor, xboxMode: true));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(editor with { CoversMonitor = false }, xboxMode: false));

        var windowed = new ForegroundApp(false, @"C:\Tools\tool.exe", CoversMonitor: false);
        Assert.Equal(OverlayRoute.App, OverlayPolicy.Route(windowed, xboxMode: true));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(windowed));

        var game = new ForegroundApp(false, @"D:\Games\game.exe", CoversMonitor: true);
        Assert.Equal(OverlayRoute.Game, OverlayPolicy.Route(game, xboxMode: true));

        var shell = new ForegroundApp(false, @"C:\Windows\explorer.exe", CoversMonitor: false);
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(shell, xboxMode: true));
    }

    [Fact]
    public void ProfilesGateTheSwitcherEffects()
    {
        var performance = GraphicsProfile.For(GraphicsQuality.Performance, true, true);
        Assert.False(performance.LivePreview);
        Assert.False(performance.RingGlow);
        var balanced = GraphicsProfile.For(GraphicsQuality.Balanced, true, true);
        Assert.True(balanced.LivePreview);
        Assert.True(balanced.RingGlow);
        Assert.False(GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, true).RingGlow);
    }
}

/// <summary>Ink Glass motion: the ring answers on the first frame and the live preview waits for a still frame.</summary>
public sealed class SwitcherMotionTests
{
    [Fact]
    public void Plate_GrowsDiscreetlyAndQuickly()
    {
        Assert.InRange(SwitcherMotion.PlateFromScale, .92f, .96f);
        Assert.InRange(SwitcherMotion.PlateGrowMs, 100, 140);
        // Something is on screen on the first frame: the ring is not a fade-in from nothing.
        Assert.InRange(SwitcherMotion.FirstFrameOpacity, .4f, 1f);
    }

    [Fact]
    public void LivePreview_WaitsForTheFrameToStandStill()
    {
        Assert.Equal(SwitcherMotion.PlateGrowMs, SwitcherMotion.LiveRevealDelayMs(opening: true, motion: true));
        Assert.Equal(SwitcherMotion.PreviewSettleMs, SwitcherMotion.LiveRevealDelayMs(opening: false, motion: true));
        // Animation effects off: nothing moves, so nothing waits.
        Assert.Equal(0, SwitcherMotion.LiveRevealDelayMs(opening: true, motion: false));
        Assert.Equal(0, SwitcherMotion.LiveRevealDelayMs(opening: false, motion: false));
    }

    [Theory]
    [InlineData(true, false, true, false, true)]
    [InlineData(false, false, true, false, false)] // Performance: the icon only.
    [InlineData(true, true, true, false, false)]   // Minimized: DWM has nothing current to show.
    [InlineData(true, false, false, false, false)] // Closed while switching.
    [InlineData(true, false, true, true, false)]   // Headless inspection renders without DWM.
    public void IconIsTheCompleteFallback(bool live, bool minimized, bool showing, bool headless, bool expected) =>
        Assert.Equal(expected, SwitcherMotion.ShowsLivePreview(live, minimized, showing, headless));

    [Fact]
    public void Performance_HasNoLivePreview() =>
        Assert.False(SwitcherMotion.ShowsLivePreview(GraphicsProfile.For(GraphicsQuality.Performance, true, true).LivePreview,
            minimized: false, showing: true, headless: false));
}

public sealed class LivePreviewGateTests
{
    [Theory]
    [InlineData(5, 119, 1)]
    [InlineData(75, 120, 45)]
    public void SteppingDuringOpen_WaitsForBothDeadlines(double stepMs, double checkMs, double remainingMs)
    {
        const double openingMs = 1000;
        var gate = new LivePreviewGate();
        gate.BeginOpening(openingMs + SwitcherMotion.PlateGrowMs);
        gate.Arm(generation: 1, selection: 0);
        gate.Cancel(); // A step cancels the old selection, but the plate is still growing.
        gate.Arm(generation: 1, selection: 1, openingMs + stepMs + SwitcherMotion.PreviewSettleMs);
        Assert.Equal(remainingMs, gate.RemainingDelayMs(openingMs + checkMs));
        Assert.Equal(0, gate.RemainingDelayMs(openingMs + checkMs + remainingMs));
    }

    [Fact]
    public void FiresOnceForTheCurrentOpeningAndSelection()
    {
        var gate = new LivePreviewGate();
        gate.Arm(generation: 4, selection: 1);
        Assert.True(gate.TryFire(4, 1));
        Assert.False(gate.TryFire(4, 1));
        Assert.False(gate.Armed);
    }

    [Fact]
    public void ATimerFromAnEarlierOpening_DoesNothing()
    {
        var gate = new LivePreviewGate();
        gate.Arm(generation: 4, selection: 1);
        // Alt released, Alt+Tab again: a new opening is armed before the old timer fires.
        gate.Arm(generation: 6, selection: 1);
        Assert.False(gate.TryFire(4, 1));
        Assert.True(gate.Armed);
        Assert.True(gate.TryFire(6, 1));
    }

    [Fact]
    public void ASteppedPastSelection_DoesNothing()
    {
        var gate = new LivePreviewGate();
        gate.Arm(generation: 2, selection: 1);
        Assert.False(gate.TryFire(2, 2));
        gate.Arm(generation: 2, selection: 2);
        Assert.True(gate.TryFire(2, 2));
    }

    [Fact]
    public void HidingCancels()
    {
        var gate = new LivePreviewGate();
        gate.Arm(generation: 2, selection: 0);
        gate.Cancel();
        Assert.False(gate.TryFire(2, 0));
    }
}
