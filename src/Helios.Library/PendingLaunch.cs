namespace Helios.Library;

/// <summary>Holds redirected activations until the primary window is ready.</summary>
public sealed class PendingLaunch
{
    private readonly object _gate = new();
    private LaunchRequest? _request;

    public void Offer(LaunchRequest request)
    {
        lock (_gate)
        {
            if (request.HasDestination || _request is not { HasDestination: true })
                _request = request;
        }
    }

    public LaunchRequest? Take()
    {
        lock (_gate)
        {
            var request = _request;
            _request = null;
            return request;
        }
    }
}
