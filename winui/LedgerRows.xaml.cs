using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using static RustyPreview.MainWindow;

namespace RustyPreview;

public sealed partial class LedgerRows : ResourceDictionary
{
    public LedgerRows() => InitializeComponent();

    internal LedgerTable Table(string name, string title, string status, string quantity, string value, bool numericStatus = false)
        => new((DataTemplate)this["LedgerLine"], name, title, status, quantity, value, numericStatus);
}

internal sealed class LedgerTable
{
    public ListView List { get; } = new() { ItemContainerStyle = StyleFor("ResultItem") };
    public Grid Body { get; } = new();
    private readonly Border empty = new() { Visibility = Visibility.Collapsed };
    private readonly Border header;

    public LedgerTable(DataTemplate template, string name, string title, string status, string quantity, string value, bool numericStatus)
    {
        List.ItemTemplate = template;
        AutomationProperties.SetName(List, name);
        header = RustyUi.Inset(RustyUi.Cells((RustyUi.Cell(title, muted: true), 2.8),
            (RustyUi.Cell(status, numericStatus, true), 1.2), (RustyUi.Cell(quantity, true, true), 1.7),
            (RustyUi.Cell(value, true, true), 1.3)));
        header.Padding = new(12, 6, 14, 6);
        Body.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Body.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(List, 1);
        Grid.SetRowSpan(empty, 2);
        Body.Children.Add(header);
        Body.Children.Add(List);
        Body.Children.Add(empty);
    }

    public void Show(IEnumerable<LedgerLine> lines, string emptyTitle, string guidance, int selected = 0)
    {
        var items = lines.ToArray();
        List.ItemsSource = items;
        List.SelectedIndex = items.Length == 0 ? -1 : selected;
        header.Visibility = List.Visibility = ShowIf(items.Length != 0);
        empty.Visibility = ShowIf(items.Length == 0);
        empty.Child = items.Length == 0 ? RustyUi.Empty("\uE8A5", emptyTitle, guidance) : null;
    }
}

public sealed record LedgerLine(string Title, string Detail, string Status, string Quantity, string Value,
    bool NumericStatus = false, int DetailLimit = 0)
{
    public TextAlignment StatusAlignment => NumericStatus ? TextAlignment.Right : TextAlignment.Left;
    public Visibility ShowDetail => MainWindow.ShowIf(Detail.Length > 0);
    public string Description => $"{Title}   {Status}   {Quantity}   {Value}\n{Detail}";
    public override string ToString() => Description;

    // Durations, rates and totals are formatted by the ledger, not recalculated from local wall times.
    internal static LedgerLine Review(string label, string detail, string period)
    {
        var fields = label.Split("   ·   ", 4, StringSplitOptions.None);
        return fields.Length == 4
            ? new($"{fields[0]} · {fields[3]}", detail, fields[1], period, fields[2], DetailLimit: 2)
            : new(label, detail, "", period, "");
    }

    internal static LedgerLine Charge(string label, bool invoice)
    {
        var lines = label.Split('\n', 2);
        var separator = invoice ? " · " : "  ·  ";
        var fields = lines[0].Split(separator);
        int suffix = invoice ? 2 : 3;
        if (lines.Length != 2 || fields.Length <= suffix) return new(label, "", "", "", "");
        var units = fields[^2].Split(" at ", 2, StringSplitOptions.None);
        if (units.Length != 2) return new(label, "", "", "", "");
        // Names can themselves contain separators. Only split off the fixed trailing fields.
        string project = string.Join(separator, fields[..^suffix]);
        return invoice
            ? new(project, lines[1], units[0], units[1], fields[^1], true)
            : new(project, lines[1], fields[^3], $"{units[0]}\n{units[1]}", fields[^1]);
    }

    internal static LedgerLine Invoice(string label)
    {
        const string separator = "   ·   ";
        var lines = label.Split('\n', 2);
        var fields = lines[0].Split(separator);
        var detail = lines.Length == 2 ? lines[1].Split(separator) : [];
        if (fields.Length < 4 || detail.Length != 3) return new(label, "", "", "", "");
        string due = fields[^1].StartsWith("Due ", StringComparison.Ordinal) ? fields[^1][4..] : fields[^1];
        return new(string.Join(separator, fields[..^2]), $"{detail[0]} · {detail[1]}",
            due, detail[2], fields[^2], true);
    }
}
