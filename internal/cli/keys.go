package cli

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"slices"
	"strings"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// maxKey is far above any key or secret, and keeps a wrong file out of memory.
const maxKey = 1 << 20

// keyNames are the names of the keys and secrets a spec names, sorted.
func keyNames(spec *bodyv1alpha1.Spec) []string {
	var names []string
	for _, plugin := range spec.GetPlugins() {
		if key := plugin.GetBrain().GetKey(); key != "" {
			names = append(names, key)
		}
		for _, box := range []*corev1alpha1.Box{plugin.GetBox(), plugin.GetConnection().GetCommandBox()} {
			for _, secret := range box.GetSecrets() {
				names = append(names, secret.GetName())
			}
		}
	}
	slices.Sort(names)
	return slices.Compact(names)
}

// readKeys reads the value of each name of the spec from the file given for it, as
// `<name>=<file>`. The values are read once and held, so that a file that can be read once, such as
// a pipe, serves each start of the launcher.
//
// No error repeats a text that was given, other than a name the spec has: a person may have given a
// value where a name or a file belongs.
func readKeys(spec *bodyv1alpha1.Spec, given []string) (map[string][]byte, error) {
	names := keyNames(spec)
	files := map[string]string{}
	for _, one := range given {
		name, path, found := strings.Cut(one, "=")
		if !found || name == "" || path == "" {
			return nil, errors.New("--key wants <name>=<file>")
		}
		if !slices.Contains(names, name) {
			have := "it names none"
			if len(names) > 0 {
				have = "it names " + strings.Join(names, ", ")
			}
			return nil, fmt.Errorf("--key: the spec names no such key or secret; %s", have)
		}
		if _, twice := files[name]; twice {
			return nil, fmt.Errorf("the key %q is given twice", name)
		}
		files[name] = path
	}
	var missing []string
	for _, name := range names {
		if _, given := files[name]; !given {
			missing = append(missing, "--key "+name+"=<file>")
		}
	}
	if missing != nil {
		return nil, fmt.Errorf("the spec names keys or secrets that were not given; add %s", strings.Join(missing, " "))
	}
	values := map[string][]byte{}
	for name, path := range files {
		value, err := readKey(path)
		// The path is left out of the error.
		var pathError *fs.PathError
		if errors.As(err, &pathError) {
			err = fmt.Errorf("%s the file: %w", pathError.Op, pathError.Err)
		}
		if err != nil {
			return nil, fmt.Errorf("--key %s: %w", name, err)
		}
		values[name] = value
	}
	return values, nil
}

func readKey(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	value, err := io.ReadAll(io.LimitReader(file, maxKey+1))
	if err != nil {
		return nil, err
	}
	if len(value) > maxKey {
		return nil, errors.New("the file is too large for a key")
	}
	if len(bytes.TrimSpace(value)) == 0 {
		return nil, errors.New("the file is empty")
	}
	return value, nil
}

// openKey returns an open file that holds value and can be read once. It is a pipe, so the value
// never is on a disk.
func openKey(value []byte) (*os.File, error) {
	read, write, err := os.Pipe()
	if err != nil {
		return nil, fmt.Errorf("make a pipe for a key: %w", err)
	}
	go func() {
		// A reader that ends early closes the pipe, and the launcher reports what it lacks.
		_, _ = write.Write(value)
		_ = write.Close()
	}()
	return read, nil
}
