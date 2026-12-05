using Microsoft.UI.Xaml;

namespace ToolkitProbe;

public partial class App : Application
{
    private Window? window;

    public App() => InitializeComponent();

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        window = new BrowserWindow();
        window.Activate();
    }
}
