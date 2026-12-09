package tui

import (
	"strings"
	"unicode"
	"unicode/utf8"
)

// A web address in a message shows underlined, and is a link: a click on
// it opens it in the browser, and a terminal that takes OSC 8 hyperlinks
// knows where it goes, where the address is broken over rows too, and
// opens it as it opens any link, on the computer the terminal runs on.

// linkEnd ends a link begun with linkStart.
const linkEnd = escape + "]8;;" + escape + "\\"

// linkStart makes what follows it a link to address.
func linkStart(address string) string {
	return escape + "]8;;" + address + escape + "\\"
}

// hyperlink is shown, underlined, as a link to address. An address with
// what a terminal would read as the end of the link shows as it is.
func hyperlink(address, shown string) string {
	if strings.IndexFunc(address, unicode.IsControl) >= 0 {
		return shown
	}

	return linkStart(address) + styleUnderline + shown + styleUnderlineOff + linkEnd
}

// linkify marks the web addresses in text, which has no styles, as links.
func linkify(text string) string {
	var out strings.Builder

	for index := 0; index < len(text); {
		if size := addressAt(text, index); size > 0 {
			address := text[index : index+size]
			out.WriteString(hyperlink(address, address))
			index += size

			continue
		}

		_, size := utf8.DecodeRuneInString(text[index:])
		out.WriteString(text[index : index+size])
		index += size
	}

	return out.String()
}

// addressAt is how long the web address that starts at index of text is,
// or nothing when none starts there: http:// or https:// at the start of a
// word, up to a space or what an address does not hold, without the
// punctuation that ends a sentence after it, nor a bracket it closes that
// it did not open.
func addressAt(text string, index int) int {
	rest := text[index:]
	scheme := 0

	switch {
	case hasPrefixFold(rest, "https://"):
		scheme = len("https://")
	case hasPrefixFold(rest, "http://"):
		scheme = len("http://")
	default:
		return 0
	}

	if wordBefore(text, index) {
		return 0
	}

	end := scheme

	for end < len(rest) {
		r, size := utf8.DecodeRuneInString(rest[end:])

		if r == utf8.RuneError || unicode.IsSpace(r) || unicode.IsControl(r) || strings.ContainsRune("<>`\"", r) {
			break
		}

		end += size
	}

	for end > scheme && trailing(rest[:end]) {
		end--
	}

	if end == scheme {
		return 0
	}

	return end
}

// trailing reports whether the last character of an address is not part of
// it: punctuation, or a bracket that closes one opened before the address.
func trailing(address string) bool {
	switch last := address[len(address)-1]; {
	case strings.IndexByte("?!.,:;*_~'", last) >= 0:
		return true
	case last == ')':
		return strings.Count(address, "(") < strings.Count(address, ")")
	case last == ']':
		return strings.Count(address, "[") < strings.Count(address, "]")
	}

	return false
}

func hasPrefixFold(text, prefix string) bool {
	return len(text) >= len(prefix) && strings.EqualFold(text[:len(prefix)], prefix)
}

// linkAt is where the link drawn at a column of a row goes, or nothing when
// there is none there.
func linkAt(row string, column int) string {
	cells, _ := cellsOf(row)
	address, at := "", 0

	for _, each := range cells {
		address = linkAfter(address, each.lead)
		wide := runeWidth(each.r)

		if wide > 0 && column >= at && column < at+wide {
			return address
		}

		at += wide
	}

	return ""
}

// linkAfter is the link in force after the escape sequences of lead, from
// address, the one in force before them.
func linkAfter(address, lead string) string {
	const opening = escape + "]8;"

	for {
		start := strings.Index(lead, opening)

		if start < 0 {
			return address
		}

		lead = lead[start+len(opening):]

		// A link ends with ST, or with BEL as older terminals had it.
		end, size := strings.Index(lead, escape+"\\"), 2

		if bell := strings.IndexByte(lead, 0x07); bell >= 0 && (end < 0 || bell < end) {
			end, size = bell, 1
		}

		if end < 0 {
			return address
		}

		_, address, _ = strings.Cut(lead[:end], ";")
		lead = lead[end+size:]
	}
}
