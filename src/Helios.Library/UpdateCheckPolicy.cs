using System.Globalization;

namespace Helios.Library;

public readonly record struct UpdateCheckAdmission(bool MayCheck, bool Persisted);

/// <summary>Reserve an automatic check durably before any network request, so restarting the hub cannot bypass the
/// throttle. An explicit manual check may still proceed when storage is unavailable, with a warning to the user.</summary>
public static class UpdateCheckPolicy
{
    public static bool AutomaticCheckDue(DateTimeOffset now, DateTimeOffset lastAttempt) =>
        now >= lastAttempt && now - lastAttempt >= TimeSpan.FromHours(12);

    public static async Task<UpdateCheckAdmission> ReserveAsync(DateTimeOffset attemptedAt, bool automatic, Func<string, Task<bool>> saveAttempt)
    {
        bool persisted = await saveAttempt(attemptedAt.ToString("O", CultureInfo.InvariantCulture));
        return new(persisted || !automatic, persisted);
    }
}
