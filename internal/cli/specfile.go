package cli

import (
	"bytes"
	"cmp"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/big"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"go.yaml.in/yaml/v3"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/reflect/protoreflect"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// machine is what the reader of a spec knows better than the person who wrote it.
type machine struct {
	home, libexec string
}

// readSpec reads a spec from a YAML file and fills in what the machine knows
// (docs/architecture/body-contract.md, "The spec as a file"). It refuses only what it cannot turn
// into the message; the core judges the rest.
func readSpec(path string, m machine) (*bodyv1alpha1.Spec, error) {
	text, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	folder, err := filepath.Abs(filepath.Dir(path))
	if err != nil {
		return nil, err
	}
	root, err := oneDocument(text)
	if err != nil {
		return nil, err
	}
	spec := &bodyv1alpha1.Spec{}
	tree, err := toJSONTree(root)
	if err != nil {
		return nil, err
	}
	resolve := func(p string) string { return m.resolve(folder, p) }
	if err := checkFields(tree, spec.ProtoReflect().Descriptor(), ""); err != nil {
		return nil, err
	}
	if err := encodeBytes(tree, resolve); err != nil {
		return nil, err
	}
	encoded, err := json.Marshal(tree)
	if err != nil {
		return nil, err
	}
	if err := protojson.Unmarshal(encoded, spec); err != nil {
		return nil, err
	}
	if err := m.fill(spec, resolve); err != nil {
		return nil, err
	}
	return spec, nil
}

// resolve turns a path of the file into a path of the machine. An empty one stays empty.
func (m machine) resolve(folder, path string) string {
	switch {
	case path == "":
		return ""
	case strings.HasPrefix(path, "~/"):
		return filepath.Join(m.home, path[2:])
	case filepath.IsAbs(path):
		return path
	}
	return filepath.Join(folder, path)
}

func (m machine) fill(spec *bodyv1alpha1.Spec, resolve func(string) string) error {
	for _, plugin := range spec.GetPlugins() {
		for _, box := range []*corev1alpha1.Box{plugin.GetBox(), plugin.GetConnection().GetCommandBox()} {
			for _, folder := range box.GetFolders() {
				folder.Source = resolve(folder.GetSource())
			}
			for _, socket := range box.GetSockets() {
				socket.Source = resolve(socket.GetSource())
			}
		}
		program := plugin.GetProgram()
		if program.GetPath() == "" {
			continue
		}
		if !strings.Contains(program.GetPath(), "/") {
			program.Path = filepath.Join(m.libexec, program.GetPath())
		} else {
			program.Path = resolve(program.GetPath())
		}
		if len(program.GetDigest()) == 0 {
			digest, err := fileDigest(program.GetPath())
			if err != nil {
				return fmt.Errorf("plugin %q: take the digest of its program: %w", plugin.GetName(), err)
			}
			program.Digest = digest
		}
	}
	return nil
}

func fileDigest(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		return nil, err
	}
	return hash.Sum(nil), nil
}

// encodeBytes puts into the two fields of bytes what protobuf's JSON form holds, base64, from what
// the file holds: a digest as `sha256:<hex>` and the path of a kind's package.
func encodeBytes(tree any, resolve func(string) string) error {
	spec, _ := tree.(map[string]any)
	plugins, _ := spec["plugins"].([]any)
	for i, item := range plugins {
		plugin, _ := item.(map[string]any)
		program, _ := plugin["program"].(map[string]any)
		value, set := program["digest"]
		if !set || value == nil {
			continue
		}
		text, _ := value.(string)
		written, found := strings.CutPrefix(text, "sha256:")
		digest, err := hex.DecodeString(written)
		if !found || err != nil || len(digest) != sha256.Size {
			return fmt.Errorf("plugins[%d].program.digest: want `sha256:` and 64 hexadecimal digits", i)
		}
		program["digest"] = base64.StdEncoding.EncodeToString(digest)
	}
	kinds, _ := spec["kinds"].([]any)
	for i, item := range kinds {
		kind, _ := item.(map[string]any)
		value, set := kind["package"]
		if !set || value == nil {
			continue
		}
		path, ok := value.(string)
		if !ok || path == "" {
			return fmt.Errorf("kinds[%d].package: want the path of the package", i)
		}
		content, err := os.ReadFile(resolve(path))
		if err != nil {
			return fmt.Errorf("kinds[%d].package: %w", i, err)
		}
		kind["package"] = base64.StdEncoding.EncodeToString(content)
	}
	return nil
}

// checkFields refuses what protobuf's JSON reader would let pass: a field under its name in that
// form in place of its name in the `.proto`, and an enum as a number. It also names the field that
// holds no list or no mapping where one is wanted, which that reader tells by a place in a text
// the person never wrote. Other values are left to that reader.
func checkFields(value any, message protoreflect.MessageDescriptor, at string) error {
	object, ok := value.(map[string]any)
	if message.ParentFile().Package() == "google.protobuf" || value == nil {
		return nil
	}
	if !ok {
		return fmt.Errorf("%s: want a mapping", cmp.Or(at, "the file"))
	}
	for name, field := range object {
		path := strings.TrimPrefix(at+"."+name, ".")
		descriptor := message.Fields().ByName(protoreflect.Name(name))
		if descriptor == nil {
			return fmt.Errorf("%s: there is no such field", path)
		}
		items := []any{field}
		if descriptor.IsList() {
			list, ok := field.([]any)
			if !ok && field != nil {
				return fmt.Errorf("%s: want a list", path)
			}
			items = list
		}
		for i, item := range items {
			itemPath := path
			if descriptor.IsList() {
				itemPath = fmt.Sprintf("%s[%d]", path, i)
			}
			switch descriptor.Kind() {
			case protoreflect.MessageKind:
				if err := checkFields(item, descriptor.Message(), itemPath); err != nil {
					return err
				}
			case protoreflect.EnumKind:
				if _, number := item.(json.Number); number {
					return fmt.Errorf("%s: write the name of the value, not its number", itemPath)
				}
			}
		}
	}
	return nil
}

// oneDocument parses text as exactly one YAML document.
func oneDocument(text []byte) (*yaml.Node, error) {
	decoder := yaml.NewDecoder(bytes.NewReader(text))
	var document, second yaml.Node
	if err := decoder.Decode(&document); err != nil {
		if errors.Is(err, io.EOF) {
			return nil, errors.New("the file is empty")
		}
		return nil, err
	}
	if err := decoder.Decode(&second); !errors.Is(err, io.EOF) {
		return nil, errors.New("the file holds more than one YAML document")
	}
	return document.Content[0], nil
}

var (
	yamlInt   = regexp.MustCompile(`^([-+]?[0-9]+|0o[0-7]+|0x[0-9a-fA-F]+)$`)
	yamlFloat = regexp.MustCompile(`^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$`)
)

// toJSONTree turns a YAML node into the values encoding/json writes, by the core schema of YAML
// 1.2. It refuses anchors, aliases, tags and a name that is there twice.
func toJSONTree(node *yaml.Node) (any, error) {
	refuse := func(what string) (any, error) {
		return nil, fmt.Errorf("line %d: %s", node.Line, what)
	}
	switch {
	case node.Kind == yaml.AliasNode:
		return refuse("aliases are not read")
	case node.Anchor != "":
		return refuse("anchors are not read")
	case node.Style&yaml.TaggedStyle != 0:
		return refuse("tags are not read")
	}
	switch node.Kind {
	case yaml.MappingNode:
		object := map[string]any{}
		for i := 0; i < len(node.Content); i += 2 {
			key, err := toJSONTree(node.Content[i])
			if err != nil {
				return nil, err
			}
			name, ok := key.(string)
			if !ok {
				return nil, fmt.Errorf("line %d: a name has to be text", node.Content[i].Line)
			}
			if _, twice := object[name]; twice {
				return nil, fmt.Errorf("line %d: %q is there twice", node.Content[i].Line, name)
			}
			if object[name], err = toJSONTree(node.Content[i+1]); err != nil {
				return nil, err
			}
		}
		return object, nil
	case yaml.SequenceNode:
		list := make([]any, len(node.Content))
		for i, item := range node.Content {
			var err error
			if list[i], err = toJSONTree(item); err != nil {
				return nil, err
			}
		}
		return list, nil
	}
	if node.Style&(yaml.DoubleQuotedStyle|yaml.SingleQuotedStyle|yaml.LiteralStyle|yaml.FoldedStyle) != 0 {
		return node.Value, nil
	}
	switch node.Value {
	case "", "~", "null", "Null", "NULL":
		return nil, nil
	case "true", "True", "TRUE":
		return true, nil
	case "false", "False", "FALSE":
		return false, nil
	case ".inf", ".Inf", ".INF", "+.inf", "+.Inf", "+.INF", "-.inf", "-.Inf", "-.INF", ".nan", ".NaN", ".NAN":
		return refuse("infinity and not-a-number have no place in a spec")
	}
	if yamlInt.MatchString(node.Value) {
		base := 10
		digits := node.Value
		if rest, ok := strings.CutPrefix(digits, "0o"); ok {
			base, digits = 8, rest
		} else if rest, ok := strings.CutPrefix(digits, "0x"); ok {
			base, digits = 16, rest
		}
		number, ok := new(big.Int).SetString(digits, base)
		if !ok {
			return refuse("not a number")
		}
		return json.Number(number.String()), nil
	}
	if yamlFloat.MatchString(node.Value) {
		number, ok := new(big.Float).SetString(node.Value)
		if !ok {
			return refuse("not a number")
		}
		return json.Number(number.Text('g', -1)), nil
	}
	return node.Value, nil
}
