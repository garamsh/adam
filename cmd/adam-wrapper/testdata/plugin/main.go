// Command plugin ends with 3 when it was given the key of the test.
package main

import (
	"io"
	"os"
)

func main() {
	if key, err := io.ReadAll(os.NewFile(6, "key")); err == nil && string(key) == "the-key" {
		os.Exit(3)
	}
	os.Exit(1)
}
