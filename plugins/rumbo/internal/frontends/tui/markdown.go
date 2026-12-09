package tui

import (
	"regexp"
	"strings"
	"unicode"
	"unicode/utf8"
)

// Styles for what the model writes, and the ones that end one effect and
// leave the others in force.
const (
	styleItalic    = escape + "[3m"
	styleUnderline = escape + "[4m"
	styleGreen     = escape + "[32m"

	// styleWeightOff ends bold and dim alike.
	styleWeightOff    = escape + "[22m"
	styleItalicOff    = escape + "[23m"
	styleUnderlineOff = escape + "[24m"
	styleColorOff     = escape + "[39m"
)

// markdown shows what the model writes as the Markdown it is: headings,
// lists, quotes, rules, code blocks, and tables, and in a line code, bold,
// italics, and links, the web addresses written bare and in code too. It
// works a line at a time, as the text arrives, and what it shows can still
// be copied: code keeps its text as it was.
type markdown struct {
	theme theme
	// fence is the mark that opened the code block the lines are in, if
	// they are in one. A mark of the same kind, as long or longer, closes it.
	fence string
	// table holds the rows of a table until it ends, so its columns line up.
	table [][]string
}

var (
	fenceLine   = regexp.MustCompile("^ {0,3}(`{3,}|~{3,})")
	headingLine = regexp.MustCompile(`^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$`)
	ruleLine    = regexp.MustCompile(`^ {0,3}([-*_])(\s*[-*_]){2,}\s*$`)
	bulletLine  = regexp.MustCompile(`^(\s*)[-*+]\s+(.*)$`)
	quoteLine   = regexp.MustCompile(`^ {0,3}>\s?(.*)$`)
	tableRule   = regexp.MustCompile(`^\s*:?-+:?\s*$`)
)

// line shows one whole line. It returns nothing while a table is still
// coming, and the table, lined up, with the line that ends it.
func (m *markdown) line(text string, width int) []string {
	var shown []string

	if m.fence == "" && isTableRow(text) {
		m.table = append(m.table, cellsOfRow(text))
		return nil
	}

	if len(m.table) > 0 {
		shown = m.theme.table(m.table, width)
		m.table = nil
	}

	// The fence that closes a code block takes no row.
	open := m.fence
	rendered := m.render(text, width, true)

	if open != "" && m.fence == "" {
		return shown
	}

	return append(shown, rendered)
}

// peek shows the line still being written, without taking it.
func (m *markdown) peek(text string, width int) []string {
	if m.fence == "" && isTableRow(text) {
		return m.theme.table(append(m.table, cellsOfRow(text)), width)
	}

	shown := m.theme.table(m.table, width)

	return append(shown, m.render(text, width, false))
}

// held is what is kept back to be shown later: a table not ended yet.
func (m *markdown) held(width int) []string {
	return m.theme.table(m.table, width)
}

// end shows what was kept back, as a text ends, and starts again outside
// any block.
func (m *markdown) end(width int) []string {
	shown := m.theme.table(m.table, width)
	m.table, m.fence = nil, ""

	return shown
}

// render shows one line outside a table. Only a whole line opens or closes
// a code block.
func (m *markdown) render(text string, width int, whole bool) string {
	// A fence shows as the language of the block it opens, and as nothing
	// where it closes one, so what a code block shows is its code alone, to
	// be selected and copied as it is. One inside a block that it does not
	// close is code, and one still being written shows as it is.
	if found := fenceLine.FindStringSubmatch(text); found != nil {
		mark := found[1]

		switch {
		case m.fence == "" && whole:
			m.fence = mark

			return styleDim + strings.TrimSpace(strings.TrimLeft(strings.TrimSpace(text), mark[:1])) + styleReset
		case m.fence != "" && strings.HasPrefix(mark, m.fence) && strings.TrimSpace(text) == mark && whole:
			m.fence = ""

			return ""
		case m.fence == "":
			return styleDim + text + styleReset
		}
	}

	if m.fence != "" {
		return m.theme.code + linkify(text) + styleReset
	}

	if found := headingLine.FindStringSubmatch(text); found != nil {
		style := styleBold

		if len(found[1]) == 1 {
			style += styleUnderline
		}

		return style + m.theme.inline(found[2]) + styleReset
	}

	if ruleLine.MatchString(text) {
		return styleDim + strings.Repeat("─", max(min(width-1, 60), 3)) + styleReset
	}

	if found := bulletLine.FindStringSubmatch(text); found != nil {
		return found[1] + "• " + m.theme.inline(found[2])
	}

	if found := quoteLine.FindStringSubmatch(text); found != nil {
		return styleDim + "│ " + styleReset + styleItalic + m.theme.inline(found[1]) + styleReset
	}

	return m.theme.inline(text)
}

// isTableRow reports whether a line is a row of a table: it starts with a
// bar, and has another one after.
func isTableRow(text string) bool {
	trimmed := strings.TrimSpace(text)

	return strings.HasPrefix(trimmed, "|") && strings.Count(trimmed, "|") >= 2
}

// escapedBar stands for a bar written after a backslash while a row is
// split: a rune no text holds.
const escapedBar = "\x00"

// cellsOfRow splits a table's row into its cells, without the bars at its
// edges. A bar after a backslash is part of its cell, in code too.
func cellsOfRow(text string) []string {
	kept := strings.ReplaceAll(strings.TrimSpace(text), `\|`, escapedBar)
	trimmed := strings.TrimSuffix(strings.TrimPrefix(kept, "|"), "|")
	cells := strings.Split(trimmed, "|")

	for index, cell := range cells {
		cells[index] = strings.ReplaceAll(strings.TrimSpace(cell), escapedBar, "|")
	}

	return cells
}

// table lines up the columns of a table, with its header in bold and the
// row under the header drawn as a rule. One too wide for width has its
// widest columns narrowed until it fits, and what a cell no longer holds in
// one line goes on in the lines under it, inside its column; its rows are
// then told apart by a rule between them. Where the columns would be too
// narrow to read, each row shows as a list of its cells instead.
func (t theme) table(rows [][]string, width int) []string {
	if len(rows) == 0 {
		return nil
	}

	styled := make([][]string, len(rows))
	widths := []int{}

	for index, row := range rows {
		for column, text := range row {
			cell := t.inline(text)

			if isRule(row) {
				cell = ""
			}

			styled[index] = append(styled[index], cell)

			if column >= len(widths) {
				widths = append(widths, 0)
			}

			widths[column] = max(widths[column], visibleWidth(cell))
		}
	}

	headed := len(rows) > 1 && isRule(rows[1])

	// Between two columns there is a bar with a space on each side.
	widths, fits := fitted(widths, width-3*(len(widths)-1))

	if !fits {
		return rowsAsLists(styled, headed)
	}

	// Each row is the lines its cells take, column by column.
	lines := make([][][]string, len(rows))
	tall := false

	for index := range rows {
		lines[index] = make([][]string, len(widths))

		for column, width := range widths {
			if column < len(styled[index]) {
				lines[index][column] = wrap(styled[index][column], width)
			}

			tall = tall || len(lines[index][column]) > 1
		}
	}

	rule := make([]string, len(widths))

	for column, width := range widths {
		rule[column] = strings.Repeat("─", width)
	}

	ruled := styleDim + strings.Join(rule, "─┼─") + styleReset
	separator := styleDim + " │ " + styleReset

	var shown []string

	for index, row := range rows {
		if isRule(row) {
			shown = append(shown, ruled)

			continue
		}

		// The header has its own rule under it, and the last row needs none.
		if tall && index > 0 && !isRule(rows[index-1]) {
			shown = append(shown, ruled)
		}

		height := 1

		for _, cell := range lines[index] {
			height = max(height, len(cell))
		}

		for line := 0; line < height; line++ {
			cells := make([]string, len(widths))

			for column, width := range widths {
				text := ""

				if line < len(lines[index][column]) {
					// A style still open ends with the text, short of the
					// spaces that fill the column.
					text = lines[index][column][line] + styleReset
				}

				cells[column] = pad(text, width)

				if index == 0 && headed {
					cells[column] = styleBold + cells[column] + styleWeightOff
				}
			}

			shown = append(shown, strings.Join(cells, separator))
		}
	}

	return shown
}

// rowsAsLists shows a table without columns: each row as its cells one under
// the other, each after the header of its column, and an empty line
// between two rows.
func rowsAsLists(styled [][]string, headed bool) []string {
	var shown []string

	body := styled

	if headed {
		body = styled[2:]
	}

	for index, row := range body {
		if index > 0 {
			shown = append(shown, "")
		}

		for column, cell := range row {
			if headed && column < len(styled[0]) {
				cell = styleBold + styled[0][column] + styleReset + styleDim + ": " + styleReset + cell
			}

			shown = append(shown, cell)
		}
	}

	return shown
}

// narrowest is the least a column is narrowed to: under it, words break so
// often that a cell is hard to read.
const narrowest = 8

// fitted narrows the widest columns, to the same width, until they take no
// more than room together, and reports whether they do.
func fitted(widths []int, room int) ([]int, bool) {
	limit := 0

	for _, width := range widths {
		limit = max(limit, width)
	}

	for ; limit > narrowest; limit-- {
		total := 0

		for _, width := range widths {
			total += min(width, limit)
		}

		if total <= room {
			break
		}
	}

	fit := make([]int, len(widths))
	total := 0

	for column, width := range widths {
		fit[column] = min(width, limit)
		total += fit[column]
	}

	return fit, total <= room
}

// isRule reports whether a table's row is the one under its header.
func isRule(row []string) bool {
	for _, cell := range row {
		if !tableRule.MatchString(cell) {
			return false
		}
	}

	return len(row) > 0
}

// escapable are the marks a backslash makes plain.
const escapable = "\\`*_{}[]()#+-.!|>~"

// inline styles the spans of one line: code, bold, italics, and links. A
// web address is a link as it is, and the marks in it are part of it. A
// mark that nothing closes stays as it is.
func (t theme) inline(text string) string {
	return t.spans(text, true)
}

// spans styles the spans of text, with its web addresses as links while
// linking, which they are not inside the label of a link.
func (t theme) spans(text string, linking bool) string {
	var out strings.Builder

	linked := func(text string) string {
		if linking {
			return linkify(text)
		}

		return text
	}

	for index := 0; index < len(text); {
		rest := text[index:]

		if size := addressAt(text, index); size > 0 {
			out.WriteString(linked(rest[:size]))
			index += size

			continue
		}

		switch {
		case rest[0] == '\\' && len(rest) > 1 && strings.IndexByte(escapable, rest[1]) >= 0:
			out.WriteByte(rest[1])
			index += 2

			continue

		case rest[0] == '`':
			ticks := len(rest) - len(strings.TrimLeft(rest, "`"))

			if end := strings.Index(rest[ticks:], rest[:ticks]); end >= 0 {
				out.WriteString(t.code + linked(rest[ticks:ticks+end]) + styleColorOff)
				index += 2*ticks + end

				continue
			}

			out.WriteString(rest[:ticks])
			index += ticks

			continue

		case strings.HasPrefix(rest, "**"):
			if end := closing(rest[2:], "**"); end >= 0 {
				out.WriteString(styleBold + t.spans(rest[2:2+end], linking) + styleWeightOff)
				index += 4 + end

				continue
			}

		case rest[0] == '*' || rest[0] == '_':
			end := closing(rest[1:], rest[:1])

			// An underscore inside a word, as in snake_case, is part of it.
			if end >= 0 && (rest[0] == '*' || (!wordBefore(text, index) && !wordAfter(text, index+2+end))) {
				out.WriteString(styleItalic + t.spans(rest[1:1+end], linking) + styleItalicOff)
				index += 2 + end

				continue
			}

		// A link to a web address takes the reader there from its label as
		// from the address shown after it; the label holds no other.
		case rest[0] == '[':
			if label, target, size, ok := link(rest); ok {
				shown := t.spans(label, false)

				if linking && addressAt(target, 0) == len(target) {
					out.WriteString(hyperlink(target, shown))
				} else {
					out.WriteString(styleUnderline + shown + styleUnderlineOff)
				}

				if target != label {
					out.WriteString(styleDim + " (" + linked(target) + ")" + styleWeightOff)
				}

				index += size

				continue
			}
		}

		_, size := utf8.DecodeRuneInString(rest)
		out.WriteString(rest[:size])
		index += size
	}

	return out.String()
}

// closing finds where mark closes a span that starts at the beginning of
// text: a span holds something, and neither starts nor ends with a space.
func closing(text, mark string) int {
	if text == "" || text[0] == ' ' {
		return -1
	}

	for from := 1; from < len(text); {
		found := strings.Index(text[from:], mark)

		if found < 0 {
			return -1
		}

		end := from + found

		if text[end-1] != ' ' {
			return end
		}

		from = end + len(mark)
	}

	return -1
}

// link reads [label](target) at the start of text, and how long it is.
func link(text string) (label, target string, size int, ok bool) {
	close := strings.Index(text, "](")

	if close < 0 || strings.ContainsAny(text[1:close], "[]") {
		return "", "", 0, false
	}

	end := strings.IndexByte(text[close+2:], ')')

	if end < 0 {
		return "", "", 0, false
	}

	return text[1:close], text[close+2 : close+2+end], close + 3 + end, true
}

func wordBefore(text string, index int) bool {
	r, _ := utf8.DecodeLastRuneInString(text[:index])

	return index > 0 && (unicode.IsLetter(r) || unicode.IsDigit(r))
}

func wordAfter(text string, index int) bool {
	r, _ := utf8.DecodeRuneInString(text[min(index, len(text)):])

	return index < len(text) && (unicode.IsLetter(r) || unicode.IsDigit(r))
}
