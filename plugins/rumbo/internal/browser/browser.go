// Package browser opens an address in the person's browser, for whatever
// asks it to: a sign-in, or a link the person clicked.
package browser

import (
	"errors"
	"os"
	"os/exec"
	"runtime"
)

// Open opens address in the person's browser, where there is one to open:
// on Linux, only in a graphical session, so a browser that would run in
// the terminal is never started. On Windows, url.dll opens it, since cmd's
// start would cut the address at its first &.
func Open(address string) error {
	var command *exec.Cmd

	switch {
	case runtime.GOOS == "darwin":
		command = exec.Command("open", address)
	case runtime.GOOS == "windows":
		command = exec.Command("rundll32", "url.dll,FileProtocolHandler", address)
	case os.Getenv("DISPLAY") != "" || os.Getenv("WAYLAND_DISPLAY") != "":
		command = exec.Command("xdg-open", address)
	default:
		return errors.New("there is no browser here to open")
	}

	if err := command.Start(); err != nil {
		return err
	}

	go command.Wait()

	return nil
}
