package tui

import (
	"strings"
	"unicode"
)

// Text is drawn with escape sequences for its styles, which take no room,
// and is measured, cut, and wrapped by the columns each rune takes.

// Terminal control sequences. A reset ends a link too, so what comes after
// it, such as the room left on a row, is never part of one.
const (
	escape       = "\x1b"
	styleReset   = escape + "[0m" + linkEnd
	styleBold    = escape + "[1m"
	styleDim     = escape + "[2m"
	styleRed     = escape + "[31m"
	styleCyan    = escape + "[36m"
	styleMagenta = escape + "[35m"
	styleYellow  = escape + "[33m"
	styleReverse = escape + "[7m"
)

// visibleWidth is how many columns text takes, without its escape
// sequences.
func visibleWidth(text string) int {
	columns := 0

	scan(text, func(r rune, escaped bool) bool {
		if !escaped {
			columns += runeWidth(r)
		}

		return true
	})

	return columns
}

// stripped is text without its escape sequences: what it shows.
func stripped(text string) string {
	var out strings.Builder

	scan(text, func(r rune, escaped bool) bool {
		if !escaped {
			out.WriteRune(r)
		}

		return true
	})

	return out.String()
}

// cut shortens text to width columns, keeping its escape sequences, and
// marks what it took away with an ellipsis.
func cut(text string, width int) string {
	if visibleWidth(text) <= width {
		return text
	}

	var out strings.Builder

	columns := 0

	scan(text, func(r rune, escaped bool) bool {
		if !escaped {
			if columns+runeWidth(r) > width-1 {
				return false
			}

			columns += runeWidth(r)
		}

		out.WriteRune(r)

		return true
	})

	return out.String() + "…" + styleReset
}

// scan calls each with every rune of text, saying whether it is part of an
// escape sequence, until each returns false. A sequence is an escape and
// one character; an escape, a bracket, and what follows up to a letter; or
// an escape, a closing bracket, and what follows up to BEL or an escape and
// a backslash, as a link is.
func scan(text string, each func(r rune, escaped bool) bool) {
	const (
		plain = iota
		escaped
		bracketed
		commanded
		ending
	)

	state := plain

	for _, r := range text {
		inside := state != plain

		switch {
		case state == escaped && r == '[':
			state = bracketed
		case state == escaped && r == ']':
			state = commanded
		case state == escaped:
			state = plain
		case state == bracketed && r >= 0x40 && r <= 0x7e:
			state = plain
		case state == commanded && r == 0x07:
			state = plain
		case state == commanded && r == 0x1b:
			state = ending
		case state == ending:
			state = plain
		case state == plain && r == 0x1b:
			state, inside = escaped, true
		}

		if !each(r, inside) {
			return
		}
	}
}

// pad fills text with spaces to width columns.
func pad(text string, width int) string {
	return text + strings.Repeat(" ", max(width-visibleWidth(text), 0))
}

// wrap breaks text into rows of at most width columns, at spaces when it
// can. Escape sequences take no room, and a row that goes on with a style
// or a link begun on the row before starts with it again, and the row
// before ends it, so what comes after that row is not part of it.
func wrap(text string, width int) []string {
	width = max(width, 1)

	var rows []string

	for _, line := range strings.Split(text, "\n") {
		cells, trailing := cellsOf(line)
		styles := ""

		for len(cells) > 0 {
			end, columns := 0, 0

			for end < len(cells) && columns+runeWidth(cells[end].r) <= width {
				columns += runeWidth(cells[end].r)
				end++
			}

			// A word that does not fit goes to the next row whole, unless it
			// is longer than a row. A row that ends where a word does needs
			// no going back.
			if end < len(cells) && cells[end].r != ' ' {
				if space := lastSpace(cells[:end]); space > 0 {
					end = space + 1
				}
			}

			var row strings.Builder

			row.WriteString(styles)
			shown := end

			for shown > 0 && cells[shown-1].r == ' ' {
				shown--
			}

			for _, each := range cells[:end] {
				styles = carried(styles, each.lead)
			}

			for _, each := range cells[:shown] {
				row.WriteString(each.lead)
				row.WriteRune(each.r)
			}

			cells = cells[end:]

			// The next row starts where the next word does.
			for end > 0 && len(cells) > 0 && cells[0].r == ' ' {
				styles = carried(styles, cells[0].lead)
				cells = cells[1:]
			}

			// What goes on to the next row ends with this one, and starts
			// again there.
			if len(cells) == 0 {
				row.WriteString(trailing)
			} else if styles != "" {
				row.WriteString(styleReset)
			}

			rows = append(rows, row.String())
		}

		if visibleWidth(line) == 0 {
			rows = append(rows, line)
		}
	}

	return rows
}

// cell is one rune that shows, with the escape sequences before it.
type cell struct {
	lead string
	r    rune
}

// cellsOf splits text into what shows, rune by rune, and the escape
// sequences after the last rune.
func cellsOf(text string) ([]cell, string) {
	var cells []cell
	var lead strings.Builder

	scan(text, func(r rune, escaped bool) bool {
		if escaped {
			lead.WriteRune(r)
		} else {
			cells = append(cells, cell{lead: lead.String(), r: r})
			lead.Reset()
		}

		return true
	})

	return cells, lead.String()
}

// carried is the styles in force after more escape sequences: what came
// since the last reset.
func carried(styles, more string) string {
	styles += more

	if index := strings.LastIndex(styles, styleReset); index >= 0 {
		styles = styles[index+len(styleReset):]
	}

	return styles
}

func lastSpace(cells []cell) int {
	for index := len(cells) - 1; index >= 0; index-- {
		if cells[index].r == ' ' {
			return index
		}
	}

	return -1
}

// runeWidth is how many columns a rune takes: none for one that combines
// with the one before, two for the wide ones of East Asian scripts and most
// emoji, and one for the rest.
func runeWidth(r rune) int {
	switch {
	case r == 0 || unicode.Is(unicode.Mn, r) || unicode.Is(unicode.Me, r) || r == 0x200d || (r >= 0xfe00 && r <= 0xfe0f):
		return 0
	case r >= 0x1100 && r <= 0x115f,
		r >= 0x2e80 && r <= 0xa4cf && r != 0x303f,
		r >= 0xac00 && r <= 0xd7a3,
		r >= 0xf900 && r <= 0xfaff,
		r >= 0xfe30 && r <= 0xfe4f,
		r >= 0xff00 && r <= 0xff60,
		r >= 0xffe0 && r <= 0xffe6,
		r >= 0x1f300 && r <= 0x1f64f,
		r >= 0x1f900 && r <= 0x1f9ff,
		r >= 0x20000 && r <= 0x3fffd:
		return 2
	}

	for _, wide := range wideEmoji {
		if r >= wide[0] && r <= wide[1] {
			return 2
		}
	}

	return 1
}

// wideEmoji are the emoji outside the blocks above that a terminal shows
// two columns wide, as ✅ and ⏳ are: the ones Unicode gives the East Asian
// width "wide".
var wideEmoji = [][2]rune{
	{0x231a, 0x231b}, {0x23e9, 0x23ec}, {0x23f0, 0x23f0}, {0x23f3, 0x23f3},
	{0x25fd, 0x25fe}, {0x2614, 0x2615}, {0x2648, 0x2653}, {0x267f, 0x267f},
	{0x2693, 0x2693}, {0x26a1, 0x26a1}, {0x26aa, 0x26ab}, {0x26bd, 0x26be},
	{0x26c4, 0x26c5}, {0x26ce, 0x26ce}, {0x26d4, 0x26d4}, {0x26ea, 0x26ea},
	{0x26f2, 0x26f3}, {0x26f5, 0x26f5}, {0x26fa, 0x26fa}, {0x26fd, 0x26fd},
	{0x2705, 0x2705}, {0x270a, 0x270b}, {0x2728, 0x2728}, {0x274c, 0x274c},
	{0x274e, 0x274e}, {0x2753, 0x2755}, {0x2757, 0x2757}, {0x2795, 0x2797},
	{0x27b0, 0x27b0}, {0x27bf, 0x27bf}, {0x2b1b, 0x2b1c}, {0x2b50, 0x2b50},
	{0x2b55, 0x2b55}, {0x1f004, 0x1f004}, {0x1f0cf, 0x1f0cf}, {0x1f18e, 0x1f18e},
	{0x1f191, 0x1f19a}, {0x1f200, 0x1f202}, {0x1f210, 0x1f23b}, {0x1f240, 0x1f248},
	{0x1f250, 0x1f251}, {0x1f260, 0x1f265}, {0x1f680, 0x1f6c5}, {0x1f6cc, 0x1f6cc},
	{0x1f6d0, 0x1f6d2}, {0x1f6d5, 0x1f6d7}, {0x1f6dc, 0x1f6df}, {0x1f6eb, 0x1f6ec},
	{0x1f6f4, 0x1f6fc}, {0x1f7e0, 0x1f7eb}, {0x1f7f0, 0x1f7f0}, {0x1fa70, 0x1fa7c},
	{0x1fa80, 0x1fa89}, {0x1fa8f, 0x1fac6}, {0x1face, 0x1fadc}, {0x1fadf, 0x1fae9},
	{0x1faf0, 0x1faf8},
}
