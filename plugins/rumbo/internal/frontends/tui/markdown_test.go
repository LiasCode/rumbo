package tui

import (
	"strings"
	"testing"
)

// plain is what a styled text shows, without its escape sequences.
func plain(text string) string {
	return stripped(text)
}

func TestSpansInALineAreStyled(t *testing.T) {
	for _, test := range []struct {
		text  string
		want  string
		shown string
	}{
		{"run `go test`", "run " + defaultTheme.code + "go test" + styleColorOff, "run go test"},
		{"a **bold** word", "a " + styleBold + "bold" + styleWeightOff + " word", "a bold word"},
		{"an *italic* and _another_", "an " + styleItalic + "italic" + styleItalicOff + " and " + styleItalic + "another" + styleItalicOff, "an italic and another"},
		{"**`code` in bold**", styleBold + defaultTheme.code + "code" + styleColorOff + " in bold" + styleWeightOff, "code in bold"},
		{"see [the docs](https://x.dev)", "see " + hyperlink("https://x.dev", "the docs") + styleDim + " (" + hyperlink("https://x.dev", "https://x.dev") + ")" + styleWeightOff, "see the docs (https://x.dev)"},
		{"[the guide](docs/guide.md)", styleUnderline + "the guide" + styleUnderlineOff + styleDim + " (docs/guide.md)" + styleWeightOff, "the guide (docs/guide.md)"},
		{"[see https://a.dev](https://b.dev)", hyperlink("https://b.dev", "see https://a.dev") + styleDim + " (" + hyperlink("https://b.dev", "https://b.dev") + ")" + styleWeightOff, "see https://a.dev (https://b.dev)"},

		// A web address is a link, and the marks in it are part of it.
		{"open https://x.dev/a_b_c/*d*/e.", "open " + hyperlink("https://x.dev/a_b_c/*d*/e", "https://x.dev/a_b_c/*d*/e") + ".", "open https://x.dev/a_b_c/*d*/e."},
		{"(at https://x.dev/wiki/Go_(language))", "(at " + hyperlink("https://x.dev/wiki/Go_(language)", "https://x.dev/wiki/Go_(language)") + ")", "(at https://x.dev/wiki/Go_(language))"},
		{"run `curl https://x.dev`", "run " + defaultTheme.code + "curl " + hyperlink("https://x.dev", "https://x.dev") + styleColorOff, "run curl https://x.dev"},
		{"**https://x.dev**", styleBold + hyperlink("https://x.dev", "https://x.dev") + styleWeightOff, "https://x.dev"},
		{"nothttps://x.dev", "nothttps://x.dev", "nothttps://x.dev"},

		// Marks nothing closes, or that are part of a word or of code, stay.
		{"snake_case_name", "snake_case_name", "snake_case_name"},
		{"2 * 3 * 4", "2 * 3 * 4", "2 * 3 * 4"},
		{"half **open", "half **open", "half **open"},
		{"`a *b*`", defaultTheme.code + "a *b*" + styleColorOff, "a *b*"},
		{`\*not italic\*`, "*not italic*", "*not italic*"},
	} {
		if got := defaultTheme.inline(test.text); got != test.want || plain(got) != test.shown {
			t.Errorf("inline(%q) = %q, want %q", test.text, got, test.want)
		}
	}
}

func TestBlocksAreShownAsWhatTheyAre(t *testing.T) {
	m := markdown{theme: defaultTheme}

	for _, test := range []struct {
		text  string
		shown string
		style string
	}{
		{"# Title", "Title", styleBold + styleUnderline},
		{"## Part ##", "Part", styleBold},
		{"- an item", "• an item", ""},
		{"  * nested", "  • nested", ""},
		{"1. first", "1. first", ""},
		{"> quoted", "│ quoted", styleDim},
		{"---", strings.Repeat("─", 39), styleDim},
		{"#hashtag", "#hashtag", ""},
	} {
		got := m.line(test.text, 40)

		if len(got) != 1 || plain(got[0]) != test.shown || !strings.HasPrefix(got[0], test.style) {
			t.Errorf("line(%q) = %q, want it to show %q", test.text, got, test.shown)
		}
	}
}

// Inside a code block nothing is styled but the code itself, and the block
// ends at a fence like the one that opened it.
func TestACodeBlockKeepsItsText(t *testing.T) {
	m := markdown{theme: defaultTheme}

	lines := []string{"```go", "x := a * b * c", "# not a heading", "~~~", "```", "**after**"}

	var shown []string

	for _, text := range lines {
		shown = append(shown, m.line(text, 40)...)
	}

	want := []string{"go", "x := a * b * c", "# not a heading", "~~~", "after"}

	if len(shown) != len(want) {
		t.Fatalf("shown %q, want %q", shown, want)
	}

	for index, row := range shown {
		if plain(row) != want[index] {
			t.Fatalf("row %d = %q, want %q", index, plain(row), want[index])
		}
	}

	if !strings.HasPrefix(shown[1], defaultTheme.code) || !strings.HasPrefix(shown[4], styleBold) {
		t.Fatalf("styles: %q", shown)
	}

	// A longer fence holds a shorter one, which does not close it.
	nested := markdown{theme: defaultTheme}
	var rows []string

	for _, text := range []string{"````", "```", "**inside**", "```", "````", "**outside**"} {
		rows = append(rows, nested.line(text, 40)...)
	}

	if len(rows) != 5 || plain(rows[2]) != "**inside**" || plain(rows[4]) != "outside" {
		t.Fatalf("nested fences: %q", rows)
	}

	// A fence still being written opens nothing.
	m.peek("```", 40)

	if m.fence != "" {
		t.Fatal("peek opened a code block")
	}
}

// A table is held back until it ends, and then shown with its columns
// lined up.
func TestATableIsLinedUp(t *testing.T) {
	m := markdown{theme: defaultTheme}

	for _, text := range []string{"| name | size |", "|---|--:|", "| a | 1 |", "| **longer** | 22 |"} {
		if shown := m.line(text, 40); shown != nil {
			t.Fatalf("a row of the table was shown at once: %q", shown)
		}
	}

	if held := m.held(40); len(held) != 4 {
		t.Fatalf("held = %q", held)
	}

	shown := m.line("after", 40)
	var rows []string

	for _, row := range shown {
		rows = append(rows, plain(row))
	}

	want := []string{"name   │ size", "───────┼─────", "a      │ 1   ", "longer │ 22  ", "after"}

	if strings.Join(rows, "\n") != strings.Join(want, "\n") {
		t.Fatalf("table:\n%s\nwant:\n%s", strings.Join(rows, "\n"), strings.Join(want, "\n"))
	}

	// One that ends with the text comes out at its end.
	m.line("| x | y |", 40)

	if ended := m.end(40); len(ended) != 1 || plain(ended[0]) != "x │ y" {
		t.Fatalf("end = %q", ended)
	}
}

// A table too wide for the screen keeps its columns: the widest are
// narrowed, and what a cell holds goes on under it, inside its column.
func TestATableTooWideIsWrappedInsideItsColumns(t *testing.T) {
	text := strings.Join([]string{
		"| name | what it does |",
		"|---|---|",
		"| `wrap` | breaks a text into rows, **at spaces** when it can |",
		"| `pad` | fills it |",
	}, "\n")

	var rows []string

	for _, row := range reply(defaultTheme, text, false, 30) {
		if visibleWidth(row) > 30 {
			t.Fatalf("a row takes %d columns of 30: %q", visibleWidth(row), plain(row))
		}

		rows = append(rows, strings.TrimRight(plain(row), " "))
	}

	want := []string{
		"name │ what it does",
		"─────┼────────────────────────",
		"wrap │ breaks a text into",
		"     │ rows, at spaces when it",
		"     │ can",
		"─────┼────────────────────────",
		"pad  │ fills it",
	}

	if strings.Join(rows, "\n") != strings.Join(want, "\n") {
		t.Fatalf("table:\n%s\nwant:\n%s", strings.Join(rows, "\n"), strings.Join(want, "\n"))
	}

	// With no room for columns that can be read, a row is a list.
	rows = nil

	for _, row := range reply(defaultTheme, text, false, 12) {
		rows = append(rows, plain(row))
	}

	if got := strings.Join(rows[len(rows)-4:], "|"); got != "name: pad|what it|does: fills|it" || rows[0] != "name: wrap" {
		t.Fatalf("list:\n%s", strings.Join(rows, "\n"))
	}
}

// A bar after a backslash is part of its cell, and an emoji takes the two
// columns the terminal gives it, so the columns stay where they are.
func TestATableKeepsItsColumnsWithBarsAndEmoji(t *testing.T) {
	text := "| state | note |\n|---|---|\n| ✅ on | `a \\| b` |\n| off | c |"

	var rows []string

	for _, row := range reply(defaultTheme, text, false, 40) {
		rows = append(rows, strings.TrimRight(plain(row), " "))
	}

	want := []string{
		"state │ note",
		"──────┼──────",
		"✅ on │ a | b",
		"off   │ c",
	}

	if strings.Join(rows, "\n") != strings.Join(want, "\n") {
		t.Fatalf("table:\n%s\nwant:\n%s", strings.Join(rows, "\n"), strings.Join(want, "\n"))
	}
}
