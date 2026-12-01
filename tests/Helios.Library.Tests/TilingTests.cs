using Helios.Library;

namespace Helios.Library.Tests;

public sealed class TilingLayoutTests
{
    private static readonly TileRect Screen = new(0, 0, 1920, 1080);

    private static Dictionary<long, TileRect> Arrange(TilingWorkspace workspace, int inner = 0, int outer = 0) =>
        workspace.Arrange(Screen, inner, outer).ToDictionary(placement => placement.Window, placement => placement.Rect);

    private static TilingWorkspace With(TilingLayout layout, params long[] windows)
    {
        var workspace = new TilingWorkspace(layout);
        foreach (long window in windows)
            workspace.Add(window);
        return workspace;
    }

    [Theory]
    [InlineData(TilingLayout.Dwindle)]
    [InlineData(TilingLayout.Master)]
    public void OneWindowFillsTheScreenInsideTheMargin(TilingLayout layout)
    {
        var rects = Arrange(With(layout, 1), inner: 10, outer: 20);
        Assert.Equal(new TileRect(20, 20, 1880, 1040), rects[1]);
    }

    [Fact]
    public void DwindleSplitsAcrossTheLongerSideAndSpiralsInward()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2, 3);
        var rects = Arrange(workspace);
        // 1 | 2 side by side, then 2 splits top and bottom because its half is taller than wide.
        Assert.Equal(new TileRect(0, 0, 960, 1080), rects[1]);
        Assert.Equal(new TileRect(960, 0, 960, 540), rects[2]);
        Assert.Equal(new TileRect(960, 540, 960, 540), rects[3]);
    }

    [Fact]
    public void DwindleLeavesTheGapBetweenTiles()
    {
        var rects = Arrange(With(TilingLayout.Dwindle, 1, 2), inner: 10, outer: 0);
        Assert.Equal(10, rects[2].X - rects[1].Right);
        Assert.Equal(1920, rects[2].Right);
    }

    [Fact]
    public void NewWindowsSplitTheFocusedOne()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        workspace.Focus(1);
        workspace.Add(3);
        var rects = Arrange(workspace);
        Assert.Equal(new TileRect(960, 0, 960, 1080), rects[2]);
        Assert.Equal(new TileRect(0, 0, 960, 540), rects[1]);
        Assert.Equal(new TileRect(0, 540, 960, 540), rects[3]);
    }

    [Fact]
    public void RemovingAWindowGivesItsSpaceToTheSibling()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2, 3);
        Assert.True(workspace.Remove(2));
        var rects = Arrange(workspace);
        Assert.Equal(new TileRect(960, 0, 960, 1080), rects[3]);
        Assert.Equal(3, workspace.Focused);
    }

    [Fact]
    public void RemovingTheFocusedWindowFocusesItsNeighbor()
    {
        var workspace = With(TilingLayout.Master, 1, 2, 3);
        workspace.Focus(2);
        workspace.Remove(2);
        Assert.Equal(1, workspace.Focused);
        workspace.Remove(1);
        workspace.Remove(3);
        Assert.Null(workspace.Focused);
        Assert.Empty(workspace.Arrange(Screen, 0, 0));
    }

    [Fact]
    public void MasterGivesTheFirstWindowTheLeftAndStacksTheRest()
    {
        var rects = Arrange(With(TilingLayout.Master, 1, 2, 3));
        Assert.Equal(new TileRect(0, 0, 1056, 1080), rects[1]);
        Assert.Equal(new TileRect(1056, 0, 864, 540), rects[2]);
        Assert.Equal(new TileRect(1056, 540, 864, 540), rects[3]);
    }

    [Fact]
    public void ColumnsCenterWhileTheyFit()
    {
        var rects = Arrange(With(TilingLayout.Columns, 1));
        Assert.Equal(new TileRect(480, 0, 960, 1080), rects[1]);
    }

    [Fact]
    public void ColumnsScrollToKeepTheFocusedColumnInView()
    {
        var workspace = With(TilingLayout.Columns, 1, 2, 3, 4);
        var placements = workspace.Arrange(Screen, 0, 0).ToDictionary(placement => placement.Window);
        // The newest column is focused, so the row has scrolled to show it at the right edge.
        Assert.Equal(new TileRect(960, 0, 960, 1080), placements[4].Rect);
        Assert.True(placements[3].OnScreen);
        Assert.False(placements[1].OnScreen);
        Assert.False(placements[2].OnScreen);

        // Focusing the column on screen does not scroll; focusing one off screen scrolls just enough.
        workspace.Focus(3);
        Assert.Equal(new TileRect(960, 0, 960, 1080), Arrange(workspace)[4]);
        workspace.Focus(1);
        var rects = Arrange(workspace);
        Assert.Equal(new TileRect(0, 0, 960, 1080), rects[1]);
        Assert.Equal(new TileRect(960, 0, 960, 1080), rects[2]);
    }

    [Fact]
    public void NewColumnsOpenBesideTheFocusedOne()
    {
        var workspace = With(TilingLayout.Columns, 1, 2, 3);
        workspace.Focus(1);
        workspace.Add(4);
        Assert.Equal([1L, 4, 2, 3], workspace.Windows);
    }

    [Fact]
    public void ColumnResizeWidensAndClamps()
    {
        var workspace = With(TilingLayout.Columns, 1);
        Assert.True(workspace.Resize(TileDirection.Right));
        Assert.Equal(.5 + TilingWorkspace.ResizeStep, workspace.ColumnWidth(1), 6);
        for (int step = 0; step < 20; step++)
            workspace.Resize(TileDirection.Right);
        Assert.Equal(1, workspace.ColumnWidth(1), 6);
        Assert.False(workspace.Resize(TileDirection.Right));
        Assert.False(workspace.Resize(TileDirection.Up));
        Assert.Equal(new TileRect(0, 0, 1920, 1080), Arrange(workspace)[1]);
    }

    [Fact]
    public void DwindleResizeMovesTheSplitOnThatAxis()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        Arrange(workspace);
        workspace.Focus(1);
        Assert.True(workspace.Resize(TileDirection.Right));
        Assert.True(Arrange(workspace)[1].Width > 960);
        // Only a side-by-side split exists, so a vertical resize has nothing to move.
        Assert.False(workspace.Resize(TileDirection.Down));
    }

    [Fact]
    public void MasterResizeMovesTheMainEdge()
    {
        var workspace = With(TilingLayout.Master, 1, 2);
        int before = Arrange(workspace)[1].Width;
        workspace.Resize(TileDirection.Left);
        Assert.True(Arrange(workspace)[1].Width < before);
    }

    [Fact]
    public void NeighborsFollowTheArrangement()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2, 3);
        Arrange(workspace);
        workspace.Focus(1);
        Assert.Equal(2, workspace.Neighbor(TileDirection.Right)); // Both right tiles touch it; ties go to the first in layout order.
        Assert.Null(workspace.Neighbor(TileDirection.Left));
        workspace.Focus(3);
        Assert.Equal(2, workspace.Neighbor(TileDirection.Up));
        Assert.Equal(1, workspace.Neighbor(TileDirection.Left));
        Assert.Null(workspace.Neighbor(TileDirection.Down));
    }

    [Fact]
    public void SwapExchangesPlacesAndKeepsFocusOnTheMovedWindow()
    {
        var workspace = With(TilingLayout.Master, 1, 2, 3);
        Arrange(workspace);
        workspace.Focus(3);
        Assert.True(workspace.Swap(TileDirection.Left));
        var rects = Arrange(workspace);
        Assert.Equal(0, rects[3].X); // Now the main window.
        Assert.Equal(3, workspace.Focused);
        Assert.Equal([3L, 2, 1], workspace.Windows);
    }

    [Fact]
    public void DwindleSwapExchangesTiles()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        var before = Arrange(workspace);
        Assert.True(workspace.Swap(1, 2));
        var after = Arrange(workspace);
        Assert.Equal(before[1], after[2]);
        Assert.Equal(before[2], after[1]);
        Assert.False(workspace.Swap(1, 1));
        Assert.False(workspace.Swap(1, 99));
    }

    [Fact]
    public void FullscreenCoversTheScreenUntilFocusMoves()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        Assert.True(workspace.ToggleFullscreen());
        Assert.Equal(new TileRect(8, 8, 1904, 1064), Arrange(workspace, 4, 8)[2]);
        workspace.Focus(1);
        Assert.Null(workspace.Fullscreen);
        Assert.Equal(8 + 950 + 4, Arrange(workspace, 4, 8)[2].X); // Back in its half: margin, first tile, gap.
    }

    [Fact]
    public void WindowAtFindsTheTileUnderAPoint()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        Arrange(workspace);
        Assert.Equal(1, workspace.WindowAt(100, 100));
        Assert.Equal(2, workspace.WindowAt(1500, 100));
        Assert.Null(workspace.WindowAt(1500, 100, except: 2));
    }

    [Fact]
    public void LayoutsCanChangeWithoutLosingWindows()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2, 3);
        foreach (var layout in Enum.GetValues<TilingLayout>())
        {
            workspace.Layout = layout;
            Assert.Equal(3, workspace.Arrange(Screen, 6, 8).Count);
        }
        Assert.False(workspace.Add(2));
    }

    [Theory]
    [InlineData(TilingLayout.Dwindle)]
    [InlineData(TilingLayout.Master)]
    public void SmallScreensWithLargeGapsNeverProduceUnusableTiles(TilingLayout layout)
    {
        // A handheld at 200% with Large gaps (36 px between tiles) and many windows.
        var workspace = new TilingWorkspace(layout);
        for (long window = 1; window <= 14; window++)
            workspace.Add(window);
        foreach (var placement in workspace.Arrange(new TileRect(0, 0, 800, 480), 36, 52))
        {
            Assert.True(placement.Rect.Width >= TilingWorkspace.MinTile, $"{layout}: {placement.Rect}");
            Assert.True(placement.Rect.Height >= TilingWorkspace.MinTile, $"{layout}: {placement.Rect}");
        }
    }

    [Fact]
    public void AFullScreenWindowIsTheDropTargetEverywhereItCovers()
    {
        var workspace = With(TilingLayout.Dwindle, 1, 2);
        workspace.ToggleFullscreen();
        Arrange(workspace);
        Assert.Equal(2, workspace.WindowAt(100, 100));
        Assert.Equal(1, workspace.WindowAt(100, 100, except: 2));
        Assert.True(workspace.ExitFullscreen());
        Assert.False(workspace.ExitFullscreen());
        Arrange(workspace);
        Assert.Equal(1, workspace.WindowAt(100, 100));
    }

    [Fact]
    public void TilesNeverOverlap()
    {
        foreach (var layout in new[] { TilingLayout.Dwindle, TilingLayout.Master })
        {
            var workspace = With(layout, 1, 2, 3, 4, 5, 6, 7);
            var rects = workspace.Arrange(Screen, 6, 10).Select(placement => placement.Rect).ToArray();
            for (int a = 0; a < rects.Length; a++)
            {
                Assert.False(rects[a].IsEmpty);
                for (int b = a + 1; b < rects.Length; b++)
                    Assert.False(rects[a].Intersects(rects[b]), $"{layout}: {rects[a]} overlaps {rects[b]}");
            }
        }
    }
}

public sealed class TilingPolicyTests
{
    private static readonly TileCandidate App = new(SwitcherCandidate: true, Resizable: true, Maximizable: true, Owned: false,
        Topmost: false, Helios: false, Game: false, ClassName: "Chrome_WidgetWin_1");

    [Fact]
    public void TilesOrdinaryAppWindows() => Assert.True(TilingPolicy.ShouldTile(App));

    [Fact]
    public void FloatsDialogsGamesHeliosAndPinnedWindows()
    {
        Assert.False(TilingPolicy.ShouldTile(App with { SwitcherCandidate = false }));
        Assert.False(TilingPolicy.ShouldTile(App with { Resizable = false }));
        Assert.False(TilingPolicy.ShouldTile(App with { Maximizable = false }));
        Assert.False(TilingPolicy.ShouldTile(App with { Owned = true }));
        Assert.False(TilingPolicy.ShouldTile(App with { Topmost = true }));
        Assert.False(TilingPolicy.ShouldTile(App with { Helios = true }));
        Assert.False(TilingPolicy.ShouldTile(App with { Game = true }));
        Assert.False(TilingPolicy.ShouldTile(App with { ClassName = "#32770" }));
    }

    [Theory]
    [InlineData(true, false, true, true)]
    [InlineData(true, false, false, false)]
    [InlineData(true, true, false, true)]
    [InlineData(false, true, true, false)]
    public void RunsInXboxModeAndOptionallyOnTheDesktop(bool enabled, bool desktop, bool xbox, bool expected) =>
        Assert.Equal(expected, TilingPolicy.IsActive(enabled, desktop, xbox));

    [Fact]
    public void GapsScaleWithTheDisplay()
    {
        Assert.Equal((0, 0), TilingPolicy.Pixels(TilingGaps.None, 2));
        Assert.Equal((10, 16), TilingPolicy.Pixels(TilingGaps.Small, 2));
        Assert.Equal((5, 8), TilingPolicy.Pixels(TilingGaps.Small, 0));
    }
}

public sealed class FrameStripLayoutTests
{
    [Fact]
    public void FramesFitAHandheldAndATv()
    {
        foreach (var (width, height) in new[] { (1280.0, 800.0), (1920.0, 1080.0), (3840.0, 2160.0) })
        {
            var metrics = FrameStripLayout.Measure(width, height, 3);
            Assert.True(metrics.Width <= width * .62f + .01f);
            Assert.True(metrics.Height <= height * .5f);
            Assert.Equal(FrameStripLayout.PreviewAspect, metrics.Width / (metrics.Height - metrics.Header), 2);
        }
    }

    [Fact]
    public void ManyWindowsShrinkFramesOnlySoFar()
    {
        var few = FrameStripLayout.Measure(1920, 1080, 2);
        var many = FrameStripLayout.Measure(1920, 1080, 12);
        Assert.True(many.Width < few.Width);
        Assert.True(many.Width >= few.Width * FrameStripLayout.MinShrink - .01f);
    }

    [Fact]
    public void ARowThatFitsIsCentered()
    {
        var metrics = new FrameMetrics(400, 290, 40, 20);
        float strip = FrameStripLayout.StripWidth(3, metrics);
        Assert.Equal(1240, strip);
        Assert.Equal((1920 - strip) / 2, FrameStripLayout.Scroll(0, 2, 3, 1920, metrics));
    }

    [Fact]
    public void AnOverflowingRowScrollsJustEnoughAndStaysPut()
    {
        var metrics = new FrameMetrics(400, 290, 40, 20);
        const float viewport = 1000;
        float x = FrameStripLayout.Scroll(0, 0, 10, viewport, metrics);
        // The first frame shows with its peek margin on the left.
        Assert.True(x > 0);
        // Moving to a frame already in view does not scroll.
        Assert.Equal(x, FrameStripLayout.Scroll(x, 1, 10, viewport, metrics));
        // The last frame ends inside the viewport and the row never runs past its end.
        float last = FrameStripLayout.Scroll(x, 9, 10, viewport, metrics);
        Assert.True(last + FrameStripLayout.FrameX(9, metrics) + metrics.Width <= viewport);
        Assert.True(last >= viewport - FrameStripLayout.StripWidth(10, metrics) - metrics.Gap * 2);
    }
}

public sealed class TilingPreferencesTests
{
    [Fact]
    public void TilingAndSwitcherChoicesRoundTrip()
    {
        var preferences = UiPreferences.Default with
        {
            Switcher = SwitcherStyle.Frames,
            Tiling = false,
            TilingOnDesktop = true,
            Layout = TilingLayout.Columns,
            Gaps = TilingGaps.Large,
            FocusBorder = false,
        };
        string json = preferences.ToJson();
        Assert.Contains("\"switcher\":\"frames\"", json);
        Assert.Contains("\"layout\":\"columns\"", json);
        Assert.Equal(preferences, UiPreferences.FromJson(json));
    }

    [Fact]
    public void OlderPreferencesTileByDefaultWithTheRing()
    {
        var preferences = UiPreferences.FromJson("""{"sounds":false}""");
        Assert.True(preferences.Tiling);
        Assert.False(preferences.TilingOnDesktop);
        Assert.Equal(SwitcherStyle.Ring, preferences.Switcher);
        Assert.Equal(TilingLayout.Dwindle, preferences.Layout);
    }

    [Fact]
    public void UnknownLayoutsFallBack() =>
        Assert.Equal(UiPreferences.Default, UiPreferences.FromJson("""{"layout":"spiral"}"""));
}
