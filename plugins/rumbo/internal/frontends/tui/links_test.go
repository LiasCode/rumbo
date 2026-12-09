package tui

import (
	"errors"
	"strings"
	"testing"

	"github.com/LiasCode/rumbo/internal/frontend"
	"github.com/LiasCode/rumbo/protocol"
)

// A web address starts with http:// or https:// at the start of a word, and
// ends where a space or what an address does not hold comes, without the
// punctuation of the sentence it is in, nor a bracket it did not open.
func TestTheAddressesInTextAreLinks(t *testing.T) {
	for text, want := range map[string]string{
		"see https://x.dev/a?b=c&d=e.":        "https://x.dev/a?b=c&d=e",
		"(at https://x.dev/wiki/Go_(lang))":   "https://x.dev/wiki/Go_(lang)",
		"at <https://x.dev/path>":             "https://x.dev/path",
		"HTTPS://X.DEV, then":                 "HTTPS://X.DEV",
		"`http://localhost:8080/` is up":      "http://localhost:8080/",
		"is it https://x.dev/?":               "https://x.dev/",
		"say \"https://x.dev/q\" to it":       "https://x.dev/q",
		"a list: [https://x.dev/1]":           "https://x.dev/1",
		"nothing after https:// here":         "",
		"nothttps://x.dev is part of a word":  "",
		"ftp://x.dev is not a web address":    "",
		"a path such as /usr/share/http/x.go": "",
	} {
		var found []string

		for index := range text {
			if size := addressAt(text, index); size > 0 {
				found = append(found, text[index:index+size])
			}
		}

		if want == "" && len(found) > 0 || want != "" && (len(found) != 1 || found[0] != want) {
			t.Errorf("addresses in %q = %q, want %q", text, found, want)
		}
	}

	shown := linkify("open https://x.dev now")

	if want := "open " + linkStart("https://x.dev") + styleUnderline + "https://x.dev" + styleUnderlineOff + linkEnd + " now"; shown != want {
		t.Fatalf("linkify = %q, want %q", shown, want)
	}

	if stripped(shown) != "open https://x.dev now" || visibleWidth(shown) != len("open https://x.dev now") {
		t.Fatalf("a link shows %q, %d columns", stripped(shown), visibleWidth(shown))
	}
}

// An address broken over rows is a link, underlined, on each of them, and
// what comes after a row, such as the room left on it, is not.
func TestALinkGoesOnOverTheRowsItIsBrokenInto(t *testing.T) {
	address := "https://auth.example.com/oauth/authorize?client_id=agent&state=abcdef"
	rows := wrap(linkify("sign in at "+address+" today"), 30)

	if got := stripped(strings.Join(rows, "|")); got != "sign in at|https://auth.example.com/oauth|/authorize?client_id=agent&sta|te=abcdef today" {
		t.Fatalf("rows %q", got)
	}

	for index, row := range rows[1:] {
		if got := linkAt(row, 0); got != address {
			t.Fatalf("row %d links to %q", index+1, got)
		}

		if !strings.Contains(row, styleUnderline) {
			t.Fatalf("row %d is not underlined: %q", index+1, row)
		}

		// The room left after the row, as the conversation draws it.
		if got := linkAt(fit(row, 40), 35); got != "" {
			t.Fatalf("after row %d, a link to %q", index+1, got)
		}
	}

	if linkAt(rows[0], 2) != "" || linkAt(rows[3], visibleWidth(rows[3])-2) != "" {
		t.Fatalf("the words around the address are a link: %q", rows)
	}
}

// A click on an address in the conversation opens it in the browser, the
// whole of it wherever it was broken; where no browser opens, it is copied
// instead, and the person is told why.
func TestAClickOnALinkOpensIt(t *testing.T) {
	s := staged(t, frontend.Handlers{}, protocol.FrontendInitializeParams{Dir: "/home/me/alpha", Provider: "toy", Model: "any"})
	address := "https://auth.example.com/oauth/authorize?" + strings.Repeat("client_id=agent&", 12) + "state=end"

	s.a.shown.add(&entry{kind: entrySaid, label: s.a.label(fromProvider), text: "Continue in your browser, at:\n" + address})

	// The second row of the address, where it was broken.
	x, y := -1, -1

	for index, row := range strings.Split(s.screen(), "\n") {
		if at := strings.Index(row, "state=end"); at >= 0 {
			x, y = len([]rune(row[:at]))+2, index
		}
	}

	if y < 0 || strings.Contains(strings.Split(s.screen(), "\n")[y], "https://") {
		t.Fatalf("the address is not broken over rows:\n%s", s.screen())
	}

	s.click(x, y)

	if len(s.opened) != 1 || s.opened[0] != address || !strings.Contains(s.screen(), "opened in the browser") {
		t.Fatalf("opened %q:\n%s", s.opened, s.screen())
	}

	// A click beside it is not on it.
	s.click(0, y-3)

	if len(s.opened) != 1 {
		t.Fatalf("opened %q", s.opened)
	}

	s.unopened = errors.New("there is no browser here to open")
	s.click(x, y)

	if len(s.desktop) != 1 || s.desktop[0] != address || !strings.Contains(s.screen(), "the link did not open here (there is no browser here to open): copied 1 line(s) to the clipboard") {
		t.Fatalf("copied %q:\n%s", s.desktop, s.screen())
	}
}
