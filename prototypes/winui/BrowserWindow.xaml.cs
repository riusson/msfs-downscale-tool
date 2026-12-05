using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Storage.Pickers;

namespace ToolkitProbe;

public sealed partial class BrowserWindow : Window
{
    private sealed record Review(Dictionary<string, string[]> packages, string? blocker);
    private Review? review;
    private Process? worker;
    private bool closed;

    public BrowserWindow()
    {
        InitializeComponent();
        Closed += (_, _) =>
        {
            closed = true;
            try { worker?.Kill(); }
            catch (InvalidOperationException) { /* Preview finished as the window closed. */ }
        };
    }

    private async void OpenPackage(object sender, RoutedEventArgs args)
    {
        OpenButton.IsEnabled = false;
        try
        {
            var picker = new FolderPicker();
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
            var folder = await picker.PickSingleFolderAsync();
            if (folder == null || closed) return;

            review = null;
            Packages.ItemsSource = null;
            Textures.ItemsSource = null;
            Status.Text = "Opening " + folder.Path;
            Activity.Visibility = Visibility.Visible;
            Activity.IsIndeterminate = true;
            var start = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "ui_probe.exe"))
            {
                ArgumentList = { "preview", folder.Path },
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
                StandardErrorEncoding = Encoding.UTF8,
            };
            using var process = Process.Start(start) ?? throw new IOException("Cannot start the Rust preview worker.");
            worker = process;
            var output = process.StandardOutput.ReadToEndAsync();
            string? detail = null;
            while (await process.StandardError.ReadLineAsync() is string line)
            {
                detail = line;
                if (!closed) Status.Text = line;
            }
            var json = await output;
            await process.WaitForExitAsync();
            if (closed) return;
            if (process.ExitCode != 0)
                throw new IOException(detail ?? $"Worker exited with code {process.ExitCode}.");
            review = JsonSerializer.Deserialize<Review>(json) ?? throw new IOException("Worker returned no preview.");
            Packages.ItemsSource = review.packages.Keys.ToArray();
            Packages.SelectedIndex = 0;
            Status.Text = review.blocker ?? "Preview complete.";
        }
        catch (Exception error)
        {
            if (!closed) Status.Text = "Preview failed: " + error.Message;
        }
        finally
        {
            worker = null;
            if (!closed)
            {
                Activity.IsIndeterminate = false;
                Activity.Visibility = Visibility.Collapsed;
                OpenButton.IsEnabled = true;
            }
        }
    }

    private void SelectPackage(object sender, SelectionChangedEventArgs args)
    {
        if (Packages.SelectedItem is string id && review != null)
        {
            var rows = review.packages[id];
            Textures.ItemsSource = rows;
            Packages.Header = $"Package · {rows.Length} textures";
        }
        else Packages.Header = "Package";
    }
}
