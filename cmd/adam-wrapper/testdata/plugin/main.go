// Command plugin says that it was started, and ends with 3 when it was given the key of the test.
package main

import (
	"io"
	"os"
)

func main() {
	_, _ = os.Stderr.WriteString("the plugin was started\n")
	if key, err := io.ReadAll(os.NewFile(6, "key")); err == nil && string(key) == "the-key" {
		os.Exit(3)
	}
	os.Exit(1)
}
