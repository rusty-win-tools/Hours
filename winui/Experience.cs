using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private static string Read(JsonElement owner, string name) => owner.GetProperty(name).GetString() ?? "";
    private static bool Flag(JsonElement owner, string name) => owner.GetProperty(name).GetBoolean();
    private static ulong Id(JsonElement row) => row.GetProperty("id").GetUInt64();
    private static TextBlock Note(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap };
    private static TextBox Field(string header, string value, int limit) => new() { Header = header, Text = value, MaxLength = limit };
    private static string DateText(DateTimeOffset date) => date.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);

    private static StackPanel Stack(params UIElement[] children)
    {
        var panel = new StackPanel { Spacing = 12 };
        foreach (var child in children) panel.Children.Add(child);
        return panel;
    }

    private static StackPanel Actions(params UIElement[] children)
    {
        var panel = Stack(children);
        panel.Orientation = Orientation.Horizontal;
        return panel;
    }

    private static Grid Fields(params FrameworkElement[] children)
    {
        var grid = new Grid { ColumnSpacing = 10 };
        foreach (var child in children)
        {
            Grid.SetColumn(child, grid.ColumnDefinitions.Count);
            grid.ColumnDefinitions.Add(new ColumnDefinition());
            grid.Children.Add(child);
        }
        return grid;
    }

    private static Grid ListPage(FrameworkElement top, FrameworkElement middle, FrameworkElement bottom)
    {
        var body = new Grid { RowSpacing = 12 };
        body.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        body.RowDefinitions.Add(new RowDefinition());
        body.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(middle, 1);
        Grid.SetRow(bottom, 2);
        body.Children.Add(top);
        body.Children.Add(middle);
        body.Children.Add(bottom);
        return body;
    }

    private static ListView List(string title)
    {
        var list = new ListView();
        AutomationProperties.SetName(list, title);
        return list;
    }

    private void ActivateRow(ListView list, Func<Task> action)
    {
        list.DoubleTapped += async (_, _) =>
        {
            if (list.SelectedIndex >= 0 && !hostDialog && !busy) await GuardAsync(action);
        };
        list.PreviewKeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter || list.SelectedIndex < 0 || hostDialog || busy) return;
            args.Handled = true;
            await GuardAsync(action);
        };
    }

    private static ComboBox Options(string header, string[] items, int index) => new()
    {
        Header = header, ItemsSource = items, SelectedIndex = index,
        HorizontalAlignment = HorizontalAlignment.Stretch
    };

    private static CalendarDatePicker DateField(string header, DateTimeOffset initial) => new()
    {
        Header = header, Date = initial, HorizontalAlignment = HorizontalAlignment.Stretch,
        MinDate = new DateTimeOffset(new DateTime(1970, 1, 1, 12, 0, 0)),
        MaxDate = new DateTimeOffset(new DateTime(2099, 12, 31, 12, 0, 0))
    };

    private static NumberBox Count(string header, int value, int min, int max) => new()
    {
        Header = header, Value = value, Minimum = min, Maximum = max,
        SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact
    };

    private static int Whole(NumberBox box) => double.IsFinite(box.Value) && box.Value == Math.Truncate(box.Value)
        ? (int)box.Value : throw new InvalidOperationException($"Use a whole number for {box.Header}.");

    private readonly Grid[] surfaces = Enumerable.Range(0, 6).Select(_ => new Grid()).ToArray();
    private readonly DispatcherTimer pulse = new() { Interval = TimeSpan.FromSeconds(1) };
    private readonly TextBlock elapsed = new() { FontSize = 54 };
    private readonly TextBlock running = Note("");
    private readonly TextBlock removed = Note("");
    private readonly TextBlock timingProject = Heading("");
    private ScrollViewer? timingView, settingsEditor;
    private Func<bool>? settingsChanged;
    private TextBox? draftCurrency;
    private readonly string[] reviewFilters = ["All", "Needs review", "Ready", "Billed"];
    private JsonElement overview;
    private JsonElement[] projects = [];
    private int currentPage;
    private ulong? projectId;
    private bool busy, polling;
    private string query = "";
    private TextBox? reviewSearch;
    private int filter, reviewPage;
    private DateTimeOffset firstDay = new(DateTime.Today.AddDays(1 - DateTime.Today.Day).AddHours(12));
    private DateTimeOffset lastDay = new(DateTime.Today.AddHours(12));
    private string? client;
    private bool billableOnly = true;
    private JsonElement Settings => overview.GetProperty("settings");
    private string Currency => Read(Settings, "currency");
    private bool Active => overview.ValueKind == JsonValueKind.Object && Flag(overview, "active");
    private bool Editable => !busy && overview.ValueKind == JsonValueKind.Object && !Active &&
        overview.GetProperty("reserved").ValueKind == JsonValueKind.Null &&
        overview.GetProperty("recovery").ValueKind == JsonValueKind.Null;
    private int SelectedProject => Math.Max(0, Array.FindIndex(projects, project => Id(project) == projectId));

    private void BuildPages()
    {
        string[] titles = ["Timer", "Review", "Projects", "Timesheet", "Invoices", "Settings"];
        string[] icons = ["\uE823", "\uE73A", "\uE8F1", "\uE9D2", "\uE8A5", "\uE713"];
        for (int i = 0; i < titles.Length; i++)
        {
            int index = i;
            AddPage(titles[i], icons[i], surfaces[i], () => Show(index));
        }
        pulse.Tick += async (_, _) => await GuardAsync(Poll);
        ReceivePathsAsync = ReviewApps;
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!hostDialog && Editable && args.DataView.Contains(StandardDataFormats.StorageItems))
                args.AcceptedOperation = DataPackageOperation.Copy;
        };
        Root.Drop += async (_, args) =>
        {
            if (hostDialog || !Editable || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var pending = args.GetDeferral();
            await GuardAsync(async () =>
            {
                string[] paths;
                try
                {
                    var files = await args.DataView.GetStorageItemsAsync();
                    if (files.Any(item => item is not StorageFile || string.IsNullOrWhiteSpace(item.Path)))
                        throw new InvalidOperationException("Drop local .exe files to review names for a project.");
                    paths = files.Select(item => item.Path).ToArray();
                }
                finally { pending.Complete(); }
                if (!hostClosing && !hostDialog) await ReviewApps(paths);
            });
        };
        AddAccelerator(VirtualKey.T, VirtualKeyModifiers.Control, async () =>
        {
            if (Active && !busy) await GuardAsync(StopTiming);
            else if (Editable) await GuardAsync(StartTiming);
        });
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control, async () =>
        {
            if (Editable) await GuardAsync(() => EditEntry(null));
        });
        AddAccelerator(VirtualKey.P, VirtualKeyModifiers.Control, async () =>
        {
            if (Editable) await GuardAsync(() => EditProject(null));
        });
        AddAccelerator(VirtualKey.E, VirtualKeyModifiers.Control, () => { if (Editable) GoTo(3); });
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (Editable && currentPage == 1) reviewSearch?.Focus(FocusState.Keyboard);
        });
        CanClosePreviewAsync = async () =>
        {
            if (busy) return false;
            if (settingsChanged?.Invoke() == true &&
                !await ConfirmAsync("Discard settings?", "Your unsaved invoice or timer preferences will be lost.", "Discard")) return false;
            if (Active) await StopTiming();
            return !Active;
        };
    }

    partial void OnPreviewClosed() => pulse.Stop();

    private void SetBody(UIElement body)
    {
        surfaces[currentPage].Children.Clear();
        surfaces[currentPage].Children.Add(body);
    }

    private Task Navigate(int index)
    {
        GoTo(index);
        return Task.CompletedTask;
    }

    private async Task Show(int index)
    {
        surfaces[currentPage].Children.Clear();
        currentPage = index;
        if (overview.ValueKind == JsonValueKind.Undefined)
        {
            SetBody(Stack(new ProgressBar { IsIndeterminate = true }, Note("Opening the local ledger…")));
            if (busy) return;
            try { await Change(new { op = "load" }); }
            catch
            {
                SetBody(Card(Stack(Heading("Could not open the ledger"),
                    Note("Close other Hours preview windows or check the local data. No time entries were replaced."),
                    ActionButton("Retry", () => Show(currentPage)))));
                throw;
            }
            return;
        }
        await Render();
    }

    private async Task Change(object request, int? destination = null, bool selectLast = false)
    {
        if (busy) throw new InvalidOperationException("Wait for the current save to finish.");
        busy = true;
        try
        {
            overview = await CallAsync(request);
            projects = overview.GetProperty("projects").EnumerateArray().ToArray();
            if (projects.Length > 0) projectId = Id(projects[selectLast ? projects.Length - 1 : SelectedProject]);
            if (Active) pulse.Start(); else pulse.Stop();
            if (destination is int index && index != currentPage) GoTo(index);
            else await Render();
            string notice = Read(overview, "notice");
            if (notice.Length > 0) Notify(notice, InfoBarSeverity.Success);
        }
        finally { busy = false; }
    }

    private async Task Render()
    {
        if (Active)
        {
            timingProject.Text = $"Timing enabled · {Read(projects[SelectedProject], "label")}";
            timingView ??= new ScrollViewer { Content = Stack(Card(Stack(timingProject,
                elapsed, running, removed, ActionButton("Stop & review", StopTiming, true))),
                Note("Only selected foreground applications count. The current interval is provisional. Closing Hours saves captured intervals for review.")) };
            SetBody(timingView);
            return;
        }
        if (overview.GetProperty("reserved").ValueKind == JsonValueKind.Object)
        {
            ShowInvoice(overview.GetProperty("reserved"), false, true);
            return;
        }
        if (overview.GetProperty("recovery").ValueKind == JsonValueKind.Number)
        {
            SetBody(Stack(Card(Stack(Heading("Interrupted timer session"),
                Note($"Timing is off. Recover {overview.GetProperty("recovery")} intervals as drafts before making other changes. Nothing is billed."),
                ActionButton("Recover to review", () => Change(new { op = "recover" }, 1), true)))));
            return;
        }
        switch (currentPage)
        {
            case 0: ShowTimer(); break;
            case 1: await ShowReview(); break;
            case 2: ShowProjects(); break;
            case 3: await ShowTimesheet(); break;
            case 4: ShowInvoices(); break;
            case 5: ShowSettings(); break;
        }
    }

    private async Task Poll()
    {
        if (polling || busy || !Active) return;
        polling = true;
        try
        {
            var live = await CallAsync(new { op = "live" });
            if (!Active || busy) return;
            if (!Flag(live, "active"))
            {
                pulse.Stop();
                await Change(new { op = "load" }, 1);
                Notify(Read(live, "notice"), InfoBarSeverity.Warning);
                return;
            }
            elapsed.Text = Read(live, "elapsed");
            running.Text = $"{Read(live, "focus")}\nSelected: {Read(projects[SelectedProject], "apps")}";
            removed.Text = $"{live.GetProperty("pieces")} closed intervals   ·   {Read(live, "excluded")} idle time excluded";
        }
        finally { polling = false; }
    }

    private async Task StopTiming()
    {
        filter = 1;
        reviewPage = 0;
        query = "";
        try { await Change(new { op = "stop" }, 1); }
        catch
        {
            await Change(new { op = "load" });
            throw;
        }
    }

    private async Task StartTiming()
    {
        if (projects.Length == 0)
        {
            await EditProject(null);
            return;
        }
        var chosen = projects[SelectedProject];
        if (Read(chosen, "apps").Length == 0)
        {
            await EditProject(chosen);
            return;
        }
        if (!await ConfirmAsync("Start foreground timing?",
            $"{Read(chosen, "label")}\nSelected names: {Read(chosen, "apps")}\n\nOnce a second, Hours checks the foreground executable and time since input. Only selected names and intervals stay on this PC. Idle cutoff: {Settings.GetProperty("idle_minutes")} min. Timing continues when minimized, up to 24 hours. No titles, contents or typed data are collected.",
            "Start timing")) return;
        elapsed.Text = "0:00:00";
        running.Text = "Starting…";
        removed.Text = "";
        await Change(new { op = "start", project = Id(chosen), confirmed = true }, 0);
    }

    private void ShowTimer()
    {
        var page = Stack();
        SetBody(new ScrollViewer { Content = page });
        if (projects.Length == 0)
        {
            page.Children.Add(Card(Stack(Heading("Timing is off"), Note($"Choose your currency before creating a project. This ledger uses {Currency}."),
                Actions(ActionButton("Create project", () => EditProject(null), true), ActionButton("Settings", () => Navigate(5))))));
            return;
        }
        var project = Options("Project", projects.Select(p => Read(p, "label")).ToArray(), SelectedProject);
        var description = Note("");
        var begin = ActionButton("Start timing…", StartTiming, true);
        void Describe()
        {
            if (project.SelectedIndex < 0) return;
            var item = projects[project.SelectedIndex];
            projectId = Id(item);
            string apps = Read(item, "apps");
            begin.Visibility = ShowIf(apps.Length > 0);
            description.Text = (Flag(item, "billable") ? $"{Currency} {Read(item, "rate")} / hour" : "Non-billable")
                + $"   ·   {Settings.GetProperty("idle_minutes")} min idle cutoff\n"
                + (apps.Length == 0 ? "Manual only. Edit this project to select applications." : $"Only while in front: {apps}");
        }
        project.SelectionChanged += (_, _) => Describe();
        Describe();
        page.Children.Add(Card(Stack(Heading("Timing is off"), project, description,
            Actions(begin, ActionButton("Manual entry", () => EditEntry(null)),
                ActionButton("Edit project & apps", () => EditProject(projects[SelectedProject]))))));
        page.Children.Add(Card(Stack(Heading($"{overview.GetProperty("needs_review")} entries need review"),
            Note("Resolve overlaps and check quiet tails before approving work. Only approved billable time can appear on a new invoice."),
            Actions(ActionButton("Review time", () => { query = ""; reviewPage = 0; filter = 1; return Navigate(1); }),
                ActionButton("Open timesheet", () => Navigate(3))))));
        page.Children.Add(Note("No foreground or input sampling until you confirm a new session. Closing Hours stops timing."));
    }

    private async Task Form(string title, FrameworkElement body, string accept, Func<bool, Task> save,
        string alternate = "", Action<ContentDialog>? configure = null, bool ctrlEnter = false)
    {
        if (hostDialog || hostClosing) return;
        var error = new InfoBar { Severity = InfoBarSeverity.Error, IsClosable = false };
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = title, PrimaryButtonText = accept,
            SecondaryButtonText = alternate, CloseButtonText = "Cancel",
            Content = Stack(new ScrollViewer { MaxHeight = Math.Max(180, Root.ActualHeight - 270), Content = body }, error)
        };
        bool submitting = false;
        async Task<bool> Save(bool primary)
        {
            if (submitting) return false;
            submitting = true;
            dialog.IsEnabled = false;
            try { await save(primary); return true; }
            catch (Exception ex) { error.Message = ex.Message; error.IsOpen = true; return false; }
            finally { dialog.IsEnabled = true; submitting = false; }
        }
        async Task Submit(ContentDialogButtonClickEventArgs args, bool primary)
        {
            var pending = args.GetDeferral();
            try { args.Cancel = !await Save(primary); }
            finally { pending.Complete(); }
        }
        dialog.PrimaryButtonClick += async (_, args) => await Submit(args, true);
        dialog.SecondaryButtonClick += async (_, args) => await Submit(args, false);
        if (ctrlEnter)
        {
            var shortcut = new KeyboardAccelerator { Key = VirtualKey.Enter, Modifiers = VirtualKeyModifiers.Control };
            shortcut.Invoked += async (_, args) =>
            {
                args.Handled = true;
                if (dialog.IsPrimaryButtonEnabled && await Save(true)) dialog.Hide();
            };
            dialog.KeyboardAccelerators.Add(shortcut);
        }
        dialog.Closing += (_, args) => args.Cancel = submitting;
        configure?.Invoke(dialog);
        hostDialog = true;
        try { await dialog.ShowAsync(); }
        finally { hostDialog = false; }
    }

    private async Task<string> AppNames(string[] paths, string existing)
    {
        if (paths.Length is < 1 or > 24 || !LocalInputPaths(paths))
            throw new InvalidOperationException("Select 1–24 .exe files on local drives.");
        var names = await CallAsync(new { op = "app_names", paths, existing });
        return names.GetString() ?? "";
    }

    private async Task ReviewApps(string[] paths)
    {
        if (!Editable) throw new InvalidOperationException("Finish loading, timing or recovery before adding application names.");
        string names = await AppNames(paths, "");
        if (!Editable || hostClosing || hostDialog) return;
        var project = Options("Project", ["New project", .. projects.Select(p => Read(p, "label"))],
            projects.Length == 0 ? 0 : SelectedProject + 1);
        int chosen = -1;
        string combined = "";
        await Form("Review application names", Stack(Note(names), project,
            Note("Only executable names are used. No application will be opened. You can edit the names before saving the project. Timing remains off.")),
            "Review project", async _ =>
            {
                int index = project.SelectedIndex;
                combined = await AppNames(paths, index > 0 ? Read(projects[index - 1], "apps") : "");
                chosen = index;
            });
        if (chosen >= 0 && Editable) await EditProject(chosen == 0 ? null : projects[chosen - 1], combined);
    }

    private void ShowProjects()
    {
        var panel = Stack(Actions(ActionButton("New project", () => EditProject(null), true),
            ActionButton("Settings", () => Navigate(5))),
            Note(projects.Length == 0 ? "Create a project for manual time or optional foreground timing." :
                "Rates apply only to new time. Client and project names lock after recording work. Drop .exe files to review their names."));
        foreach (var project in projects)
        {
            var buttons = Actions(ActionButton("Edit", () => EditProject(project)),
                ActionButton("Use for timer", () => { projectId = Id(project); return Navigate(0); }));
            if (!Flag(project, "used"))
                buttons.Children.Add(ActionButton("Remove", async () =>
                {
                    if (await ConfirmAsync("Remove unused project?", $"Remove {Read(project, "label")}, its rate and app list?", "Remove"))
                        await Change(new { op = "remove_project", id = Id(project) });
                }));
            var apps = Read(project, "apps");
            var price = Flag(project, "billable") ? $"{Currency} {Read(project, "rate")} / hour" : "Non-billable";
            panel.Children.Add(Card(Stack(Heading(Read(project, "label")),
                Note($"{price}   ·   {(apps.Length == 0 ? "Manual only" : apps)}"), buttons)));
        }
        SetBody(new ScrollViewer { Content = panel });
    }

    private Task EditProject(JsonElement? existing, string? suggested = null)
    {
        if (existing is null && projects.Length == 0 && draftCurrency is not null && draftCurrency.Text != Currency)
            throw new InvalidOperationException("Save or revert your currency change before creating a project.");
        string Value(string key) => existing is { } row ? Read(row, key) : "";
        var customer = Field("Client", Value("client"), 100);
        var name = Field("Project", Value("name"), 100);
        customer.IsReadOnly = name.IsReadOnly = existing is { } project && Flag(project, "used");
        var rate = Field($"{Currency} per hour", existing.HasValue ? Value("rate") : "0.00", 14);
        var billable = new CheckBox { Content = "Billable by default", IsChecked = existing is { } p && Flag(p, "billable") };
        var apps = Field("Optional executable names", suggested ?? Value("apps"), 7400);
        apps.PlaceholderText = "editor.exe, studio.exe";
        var error = Note("");
        bool choosing = false;
        async Task Propose(string[]? paths)
        {
            if (choosing) return;
            choosing = true;
            apps.IsReadOnly = true;
            error.Text = "";
            try
            {
                if (paths is null)
                {
                    if (await OpenFileAsync(".exe") is not string path) return;
                    paths = [path];
                }
                string names = await AppNames(paths, apps.Text);
                if (!hostClosing && apps.IsLoaded) apps.Text = names;
            }
            catch (Exception ex) { error.Text = ex.Message; }
            finally { choosing = false; apps.IsReadOnly = false; }
        }
        var pick = ActionButton("Add executable name…", () => Propose(null));
        apps.AllowDrop = true;
        apps.DragOver += (_, args) =>
        {
            args.Handled = true;
            args.AcceptedOperation = !choosing && args.DataView.Contains(StandardDataFormats.StorageItems)
                ? DataPackageOperation.Copy : DataPackageOperation.None;
        };
        apps.Drop += async (_, args) =>
        {
            args.Handled = true;
            if (choosing || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var deferral = args.GetDeferral();
            try
            {
                var files = await args.DataView.GetStorageItemsAsync();
                if (files.Any(file => file is not StorageFile))
                    throw new InvalidOperationException("Drop .exe files, not folders.");
                if (apps.IsLoaded) await Propose(files.Select(file => file.Path).ToArray());
            }
            catch (Exception ex) { error.Text = ex.Message; }
            finally { deferral.Complete(); }
        };
        return Form(existing.HasValue ? "Edit project" : "New project",
            Stack(customer, name, Fields(rate, billable), apps, pick, error,
                Note("Enter names or drop .exe files onto the names field. Up to 24 exact names, not paths. All installations with the same name match. Saving (Ctrl+Enter) does not start timing.")),
            "Save project", _ => choosing ? throw new InvalidOperationException("Wait for the name check to finish.")
                : Change(new { op = "project", id = existing?.GetProperty("id").GetUInt64(),
                client = customer.Text, name = name.Text, rate = rate.Text, billable = billable.IsChecked == true, apps = apps.Text },
                selectLast: existing is null), ctrlEnter: true);
    }

    private async Task ShowReview()
    {
        var search = Field("Client, project, note, app or #ID", query, 300);
        reviewSearch = search;
        var choice = Options("Status", reviewFilters, filter);
        var list = List("Time entries");
        var details = Note("Reading entries…");
        details.MaxLines = 3;
        var count = Note("");
        JsonElement[] rows = [];
        JsonElement? Selected() => list.SelectedIndex >= 0 && list.SelectedIndex < rows.Length ? rows[list.SelectedIndex] : null;
        Task Open() => Selected() is { } item ? OpenEntry(item) : Task.CompletedTask;
        var edit = ActionButton("Review", Open, true);
        ActivateRow(list, Open);
        var overlap = ActionButton("Open overlap", async () =>
        {
            if (Selected() is not { } row || row.GetProperty("overlap") is not { ValueKind: JsonValueKind.Number } id) return;
            var other = await CallAsync(new { op = "find_entry", id = id.GetUInt64() });
            if (Editable && list.IsLoaded && currentPage == 1) await OpenEntry(other);
        });
        async Task Remove()
        {
            if (Selected() is { } row && row.GetProperty("invoice").ValueKind == JsonValueKind.Null
                && await ConfirmAsync("Remove this entry?",
                $"Permanently remove unbilled entry #{Id(row)}?", "Remove"))
                await Change(new { op = "remove_entry", id = Id(row) });
        }
        var remove = ActionButton("Remove", Remove);
        list.PreviewKeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Delete || hostDialog || !Editable) return;
            args.Handled = true;
            await GuardAsync(Remove);
        };
        void Describe()
        {
            var row = Selected();
            bool billed = row is { } record && record.GetProperty("invoice").ValueKind == JsonValueKind.Number;
            edit.Visibility = ShowIf(row.HasValue);
            edit.Content = billed ? "View invoice" : "Review";
            remove.Visibility = ShowIf(row.HasValue && !billed);
            overlap.Visibility = ShowIf(row is { } candidate && candidate.GetProperty("overlap").ValueKind == JsonValueKind.Number);
            details.Text = row is { } item ? $"{Read(item, "label")}\n{Read(item, "note")}   {Read(item, "activity")}"
                : "No matching entries. Try a different filter or add time.";
            ToolTipService.SetToolTip(details, details.Text);
        }
        list.SelectionChanged += (_, _) => Describe();
        var previous = new Button { Content = "Previous" };
        var next = new Button { Content = "Next" };
        int generation = 0;
        var delay = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(240) };
        search.TextChanged += (_, _) => { delay.Stop(); delay.Start(); };
        search.Unloaded += (_, _) => delay.Stop();
        delay.Tick += async (_, _) =>
        {
            delay.Stop();
            if (search.IsLoaded && reviewSearch == search && Editable) await GuardAsync(() => Fetch(0));
        };
        previous.Click += async (_, _) => await GuardAsync(() => Fetch(reviewPage - 1));
        next.Click += async (_, _) => await GuardAsync(() => Fetch(reviewPage + 1));
        async Task Fetch(int page)
        {
            delay.Stop();
            int request = ++generation;
            query = search.Text;
            filter = choice.SelectedIndex;
            var result = await CallAsync(new { op = "review", query, filter = (string)choice.SelectedItem, page = Math.Max(0, page) });
            if (currentPage != 1 || reviewSearch != search || Active || request != generation) return;
            reviewPage = result.GetProperty("page").GetInt32();
            rows = result.GetProperty("items").EnumerateArray().ToArray();
            count.Text = $"{result.GetProperty("total")} matching · Page {reviewPage + 1}";
            previous.Visibility = ShowIf(reviewPage > 0);
            next.Visibility = ShowIf(Flag(result, "more"));
            list.ItemsSource = rows.Select(row => $"{Read(row, "label")}\n{Read(row, "start")} – {Read(row, "end")}   ·   " +
                $"{(Read(row, "activity") is { Length: > 0 } activity ? activity : "Manual")}   ·   {Read(row, "note")}").ToArray();
            list.SelectedIndex = rows.Length > 0 ? 0 : -1;
            Describe();
        }
        search.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter) return;
            args.Handled = true;
            await GuardAsync(() => Fetch(0));
        };
        choice.SelectionChanged += async (_, _) =>
        {
            if (choice.SelectedIndex >= 0) await GuardAsync(() => Fetch(0));
        };
        SetBody(ListPage(Stack(Fields(search, choice), Actions(ActionButton("Apply filter", () => Fetch(0)),
                ActionButton("Manual entry", () => EditEntry(null)), previous, next, count)),
            list, Card(Stack(details, Actions(edit, overlap, remove)))));
        await Fetch(reviewPage);
    }

    private Task OpenEntry(JsonElement item) => item.GetProperty("invoice").ValueKind == JsonValueKind.Number
        ? OpenIssued(item.GetProperty("invoice").GetUInt64()) : EditEntry(item);

    private Task EditEntry(JsonElement? old)
    {
        if (projects.Length == 0) return EditProject(null);
        int index = old is { } entry ? Array.FindIndex(projects, p => Id(p) == entry.GetProperty("project").GetUInt64()) : SelectedProject;
        var selection = Options("Project", projects.Select(p => Read(p, "label")).ToArray(), index);
        var rate = Field($"{Currency} per hour", Read(old ?? projects[index], "rate"), 14);
        var billable = new CheckBox { Content = "Billable", IsChecked = Flag(old ?? projects[index], "billable") };
        void Defaults()
        {
            if (selection.SelectedIndex < 0) return;
            var defaults = projects[selection.SelectedIndex];
            rate.Text = Read(defaults, "rate");
            billable.IsChecked = Flag(defaults, "billable");
        }
        selection.SelectionChanged += (_, _) => Defaults();
        var now = DateTimeOffset.UtcNow;
        string Stamp(string key, int offset) => old is { } row ? Read(row, key)
            : now.AddMinutes(offset).ToLocalTime().ToString("yyyy-MM-dd HH:mm:ss", CultureInfo.InvariantCulture);
        var start = Field("Started", Stamp("start", -30), 19);
        var end = Field("Ended", Stamp("end", 0), 19);
        var note = Field("Description · visible on invoices", old is { } e ? Read(e, "note") : "", 300);
        var message = Note("Checking rate and time…");
        var form = Stack(selection, Note("Windows local time · YYYY-MM-DD HH:MM[:SS]"), start, end, note, Fields(rate, billable),
            ActionButton("Use project defaults", () => { Defaults(); return Task.CompletedTask; }), message);
        if (old is { } original && Read(original, "activity") is { Length: > 0 } activity)
        {
            form.Children.Add(Note(activity));
            if (Read(original, "trim") is { Length: > 0 } trimmed)
            {
                var trim = ActionButton("Trim quiet tail", () => { end.Text = trimmed; return Task.CompletedTask; });
                end.TextChanged += (_, _) => trim.Visibility = ShowIf(end.Text == Read(original, "end"));
                form.Children.Add(trim);
            }
            if (Flag(original, "all_quiet"))
                form.Children.Add(Note("The entire interval was quiet. Check it before approval."));
        }
        object Values() => new { id = old?.GetProperty("id").GetUInt64(), project = Id(projects[selection.SelectedIndex]),
            start = start.Text, end = end.Text, note = note.Text, rate = rate.Text, billable = billable.IsChecked == true };
        void Configure(ContentDialog dialog)
        {
            var debounce = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(220) };
            int revision = 0;
            void Edited()
            {
                ++revision;
                dialog.IsPrimaryButtonEnabled = dialog.IsSecondaryButtonEnabled = false;
                message.Text = "Checking rate and time…";
                debounce.Stop();
                debounce.Start();
            }
            debounce.Tick += async (_, _) =>
            {
                debounce.Stop();
                int request = revision;
                if (selection.SelectedIndex < 0) return;
                try
                {
                    var check = await CallAsync(new { op = "inspect", entry = Values() });
                    if (revision != request) return;
                    message.Text = Read(check, "message");
                    dialog.IsPrimaryButtonEnabled = Flag(check, "approve");
                    dialog.IsSecondaryButtonEnabled = true;
                }
                catch (Exception ex) { if (revision == request) message.Text = ex.Message; }
            };
            dialog.Closed += (_, _) => { ++revision; debounce.Stop(); };
            selection.SelectionChanged += (_, _) => Edited();
            billable.Checked += (_, _) => Edited();
            billable.Unchecked += (_, _) => Edited();
            foreach (var field in new[] { start, end, rate, note }) field.TextChanged += (_, _) => Edited();
            Edited();
        }
        return Form(old is { } value ? $"Review entry #{Id(value)}" : "Manual entry", form, "Approve & save",
            approved => Change(new { op = "entry", entry = Values(), reviewed = approved }), "Save draft", Configure);
    }

    private sealed record SheetRange(string from, string to, string? client, bool billable_only);

    private async Task ShowTimesheet()
    {
        var from = DateField("From", firstDay);
        var to = DateField("Through", lastDay);
        var clients = projects.Select(p => Read(p, "client")).Distinct().Order().ToArray();
        var customer = Options("Client", ["All clients", .. clients], Array.IndexOf(clients, client) + 1);
        var billable = new CheckBox { Content = "Billable only", IsChecked = billableOnly };
        var summary = Note("Checking hours and overlaps…");
        var list = List("Filtered timesheet");
        var pageText = Note("");
        int page = 0;
        int generation = 0;
        JsonElement[] items = [];
        SheetRange? shown = null;
        SheetRange ReadRange()
        {
            firstDay = from.Date ?? throw new InvalidOperationException("Choose the start date.");
            lastDay = to.Date ?? throw new InvalidOperationException("Choose the end date.");
            client = customer.SelectedIndex > 0 ? (string)customer.SelectedItem : null;
            billableOnly = billable.IsChecked == true;
            return new(DateText(firstDay), DateText(lastDay), client, billableOnly);
        }
        SheetRange Applied() => shown is not null && shown == ReadRange() ? shown
            : throw new InvalidOperationException("Apply the changed date and client filters first.");
        var previous = new Button { Content = "Previous" };
        var next = new Button { Content = "Next" };
        var invoice = ActionButton("Preview invoice", async () =>
        {
            var result = await CallAsync(new { op = "preview", range = Applied() });
            if (currentPage == 3 && list.IsLoaded && Editable) ShowInvoice(result, false, false);
        }, true);
        var csv = ActionButton("Save CSV", async () =>
        {
            var range = Applied();
            var path = await NewPath("timesheet", ".csv");
            if (path is null) return;
            await WriteFile(new { op = "csv", range, path });
            Notify("Saved all matching rows. No billing was recorded.", InfoBarSeverity.Success);
        });
        async Task Open()
        {
            if (list.SelectedIndex < 0 || list.SelectedIndex >= items.Length) return;
            var entry = await CallAsync(new { op = "find_entry", id = Id(items[list.SelectedIndex]) });
            if (currentPage == 3 && list.IsLoaded && Editable) await OpenEntry(entry);
        }
        ActivateRow(list, Open);
        var review = ActionButton("Open entry", Open);
        previous.Click += async (_, _) => await GuardAsync(() => Fetch(page - 1));
        next.Click += async (_, _) => await GuardAsync(() => Fetch(page + 1));
        async Task Fetch(int index)
        {
            int request = ++generation;
            var range = ReadRange();
            var result = await CallAsync(new { op = "sheet", range, page = Math.Max(0, index) });
            if (request != generation || currentPage != 3 || Active) return;
            shown = range;
            page = result.GetProperty("page").GetInt32();
            previous.Visibility = ShowIf(page > 0);
            next.Visibility = ShowIf(Flag(result, "more"));
            pageText.Text = $"{result.GetProperty("total")} entries · Page {page + 1}";
            items = result.GetProperty("items").EnumerateArray().ToArray();
            list.ItemsSource = items.Select(item => Read(item, "label")).ToArray();
            list.SelectedIndex = items.Length == 0 ? -1 : 0;
            review.Visibility = csv.Visibility = ShowIf(items.Length > 0);
            invoice.Visibility = ShowIf(range.client is not null && Flag(result, "can_bill"));
            summary.Text = items.Length == 0 ? "No matching entries. Adjust dates, client or billable filter."
                : Read(result, "summary");
        }
        Task Preset(bool month)
        {
            var today = DateTime.Today;
            from.Date = new DateTimeOffset(today.AddDays(month ? 1 - today.Day : -6).AddHours(12));
            to.Date = new DateTimeOffset(today.AddHours(12));
            return Fetch(0);
        }
        SetBody(ListPage(Stack(Fields(from, to, customer), Actions(billable, ActionButton("Apply", () => Fetch(0)),
                ActionButton("This month", () => Preset(true)), ActionButton("Last 7 days", () => Preset(false))),
                Actions(previous, next, pageText), summary),
            list, Stack(Note("Inclusive dates by local start. Apply one client to invoice reviewed, unbilled time."), Actions(invoice, review, csv))));
        await Fetch(0);
    }

    private async Task WriteFile(object request)
    {
        if (!Editable) throw new InvalidOperationException("Finish the current action first.");
        busy = true;
        try { await CallAsync(request); }
        finally { busy = false; }
    }

    private async Task<string?> NewPath(string name, string extension)
    {
        var field = Field("New filename", name + extension, 180);
        string? output = null;
        await Form("Save a new file", Stack(field, Note("Next, choose a local folder. Existing files are not replaced.")),
            "Continue", _ =>
            {
                string value = field.Text.Trim();
                if (value.Length == 0 || value.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                    throw new InvalidOperationException("Enter a filename without a path.");
                output = value.EndsWith(extension, StringComparison.OrdinalIgnoreCase) ? value : value + extension;
                return Task.CompletedTask;
            });
        if (output is null || hostClosing || hostDialog) return null;
        hostDialog = true;
        try { return await OpenFolderAsync() is { } folder ? Path.Combine(folder, output) : null; }
        finally { hostDialog = false; }
    }

    private void ShowInvoices()
    {
        var history = overview.GetProperty("invoices").EnumerateArray().ToArray();
        var list = List("Issued invoices");
        list.ItemsSource = history.Select(inv => Read(inv, "label")).ToArray();
        list.SelectedIndex = history.Length == 0 ? -1 : 0;
        Task Open() => list.SelectedIndex < 0 ? Task.CompletedTask
            : OpenIssued(history[list.SelectedIndex].GetProperty("number").GetUInt64());
        var open = ActionButton("View invoice", Open, true);
        ActivateRow(list, Open);
        open.Visibility = ShowIf(history.Length != 0);
        SetBody(ListPage(Note(history.Length == 0 ? "No invoices yet. Set your invoice name in Settings, then choose one client in Timesheet."
            : "Issued lines are locked. Save another copy with the original number and terms."), list,
            Actions(open, ActionButton("Timesheet", () => Navigate(3)))));
    }

    private async Task OpenIssued(ulong number)
    {
        int page = currentPage;
        var invoice = await CallAsync(new { op = "invoice", number });
        if (page == currentPage && Editable) ShowInvoice(invoice, true, false);
    }

    private void ShowInvoice(JsonElement invoice, bool issued, bool reserved)
    {
        ulong number = invoice.GetProperty("number").GetUInt64();
        var lines = List("Invoice lines");
        lines.ItemsSource = invoice.GetProperty("lines").Deserialize<string[]>();
        var description = reserved ? "Interrupted issue: the file may already exist. Save this same invoice under a new name to finish, without a second charge."
            : issued ? "Original issued invoice. Saving another copy does not bill again." : "Preview only. Issuing will permanently lock these time entries.";
        var actions = Actions(ActionButton(issued ? "Save another copy" : reserved ? "Finish invoice" : "Issue & save HTML", async () =>
        {
            if (!issued && !await ConfirmAsync(reserved ? "Finish this invoice?" : "Issue this invoice?",
                $"{Read(invoice, "label")}\nThe listed entries will be locked. A local HTML file will be saved. Nothing is sent.",
                reserved ? "Finish" : "Issue")) return;
            string? path = await NewPath(Read(invoice, "code"), ".html");
            if (path is null) return;
            if (issued)
            {
                await WriteFile(new { op = "copy", number, path });
                Notify("Saved another copy without changing billing.", InfoBarSeverity.Success);
                return;
            }
            ulong preview_id = reserved ? 0 : invoice.GetProperty("preview_id").GetUInt64();
            try { await Change(new { op = "issue", number, preview_id, confirmed = true, path }, 4); }
            catch
            {
                await Change(new { op = "load" });
                throw;
            }
        }, true));
        if (!reserved) actions.Children.Add(ActionButton("Back", Render));
        SetBody(ListPage(Stack(Heading(Read(invoice, "label")),
            Note($"{Read(invoice, "issuer")}   ·   {Read(invoice, "contact")}\nIssued {Read(invoice, "issued")}   ·   {Read(invoice, "elapsed")} worked   ·   {Read(invoice, "terms")}")),
            lines, Stack(Note(description), actions)));
    }

    private void ShowSettings()
    {
        if (settingsEditor is not null && settingsChanged?.Invoke() == true)
        {
            if (draftCurrency is not null) draftCurrency.IsReadOnly = projects.Length > 0;
            SetBody(settingsEditor);
            return;
        }
        var issuer = Field("Name or business", Read(Settings, "issuer"), 120);
        var contact = Field("Contact", Read(Settings, "contact"), 200);
        var terms = Field("Payment terms", Read(Settings, "terms"), 300);
        var currency = Field("Currency", Currency, 3);
        draftCurrency = currency;
        currency.IsReadOnly = projects.Length > 0;
        var due = Count("Due after (days)", Settings.GetProperty("due_days").GetInt32(), 0, 120);
        var idle = Count("Idle cutoff (minutes)", Settings.GetProperty("idle_minutes").GetInt32(), 1, 30);
        settingsChanged = () => issuer.Text != Read(Settings, "issuer") || contact.Text != Read(Settings, "contact")
            || terms.Text != Read(Settings, "terms") || currency.Text != Currency ||
            due.Value != Settings.GetProperty("due_days").GetInt32() || idle.Value != Settings.GetProperty("idle_minutes").GetInt32();
        var editor = new ScrollViewer();
        editor.Content = Stack(Card(Stack(Heading("Invoice identity"), issuer, contact, terms,
                Fields(currency, due), Note("One currency with two decimal places. Currency is fixed while projects exist."))),
            Card(Stack(Heading("Optional app timing"), idle, Note("At the cutoff, the entire quiet tail is excluded. Check shorter tails in Review."))),
            Actions(ActionButton("Save settings", async () =>
            {
                editor.IsEnabled = false;
                try
                {
                    await Change(new { op = "settings", settings = new
                        { issuer = issuer.Text.Trim(), contact = contact.Text.Trim(), terms = terms.Text.Trim(), currency = currency.Text,
                            due_days = Whole(due), idle_minutes = Whole(idle) } });
                    if (settingsEditor == editor)
                    {
                        settingsEditor = null;
                        settingsChanged = null;
                        draftCurrency = null;
                        if (currentPage == 5) ShowSettings();
                    }
                }
                finally { editor.IsEnabled = true; }
            }, true), ActionButton("Revert", () => { settingsEditor = null; ShowSettings(); return Task.CompletedTask; })));
        settingsEditor = editor;
        SetBody(editor);
    }
}
