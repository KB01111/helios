using System.Numerics;
using Helios_Launcher.Windows;
using Helios.Library;

namespace Helios_Launcher.Graphics;

/// <summary>
/// How the app switcher draws its windows: the ring (<see cref="AppRing"/>) or the row of frames
/// (<see cref="WindowFrames"/>). The switcher window drives either one with the same commands.
/// </summary>
internal interface ISwitcherView
{
    int Count { get; }

    /// <summary>The entry keys and buttons have moved to.</summary>
    int Selected { get; }

    /// <summary>The entry under the pointer, or -1.</summary>
    int Hovered { get; }

    /// <summary>What the caption, preview and a commit refer to: the hovered entry, else the selected one.</summary>
    int Focused { get; }

    /// <summary>Takes over the shared composition host when the switcher opens in this style.</summary>
    void Attach();

    /// <summary>Paints the view with this opening's Ink Glass material (palette, accent, profile, contrast theme).</summary>
    void ApplySurface(SwitcherSurface surface);
    void Populate(IReadOnlyList<TaskWindow> windows, int selected, double rasterScale);
    void Clear();
    void AnimateOpen();
    void Move(int direction);
    void SetHover(int index);

    /// <summary>Selects an entry. False when it was already selected.</summary>
    bool TurnTo(int index);

    void AnimateCommit(int chosen);
    void AnimateCancel();
    void RemoveAt(int index, Action removed);

    /// <summary>The entry under a point in the stage, or -1. A click may favor the foreground entry.</summary>
    int ItemAt(Vector2 point, bool forClick = false);
}
