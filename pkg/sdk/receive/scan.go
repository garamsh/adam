package receive

import (
	"errors"
	"fmt"
	"unicode/utf8"

	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/reflect/protoreflect"

	"github.com/garamsh/adam/pkg/sdk/kind"
)

const (
	// maxParts is the most fields and entries of one action's arguments, at all depths together.
	maxParts = 65_536
	// maxDepth is the most messages inside each other in one action's arguments. It is below what the
	// decoders of both SDKs take, so that both refuse the same.
	maxDepth = 64
)

var errCut = errors.New("the arguments cannot be read")

// scan looks at the bytes of an action's arguments before they are decoded, since a few bytes can
// stand for a value that takes many times their size in memory. It refuses bytes that hold too much, a
// field that the kind does not know, or one in another form than the kind's.
func scan(k *kind.Package, descriptor protoreflect.MessageDescriptor, b []byte) error {
	s := scanner{kind: k}
	return s.message(descriptor, b, 0)
}

type scanner struct {
	kind  *kind.Package
	parts int
}

func (s *scanner) message(descriptor protoreflect.MessageDescriptor, b []byte, depth int) error {
	if depth > maxDepth {
		return errors.New("the arguments are nested too deep")
	}
	entries := map[protowire.Number]int{}
	for len(b) > 0 {
		number, wire, n := protowire.ConsumeTag(b)
		if n < 0 {
			return errCut
		}
		b = b[n:]
		field := descriptor.Fields().ByNumber(number)
		if field == nil {
			return fmt.Errorf("%s holds the unknown field %d", descriptor.Name(), number)
		}
		count, n, err := s.value(field, wire, b, depth)
		if err != nil {
			return err
		}
		b = b[n:]
		if s.parts += count; s.parts > maxParts {
			return errors.New("the arguments hold too many fields and entries")
		}
		entries[number] += count
		if most := s.kind.Fields[field.FullName()].GetMaxItems(); most != 0 && uint64(entries[number]) > uint64(most) {
			return fmt.Errorf("the field %s has too many entries", field.Name())
		}
	}
	return nil
}

// value passes over one value. It returns how many entries it holds and its length.
func (s *scanner) value(field protoreflect.FieldDescriptor, wire protowire.Type, b []byte, depth int) (int, int, error) {
	single := wireType(field.Kind())
	packed := wire == protowire.BytesType && single != wire && field.IsList()
	if field.Kind() == protoreflect.GroupKind || wire != single && !packed {
		return 0, 0, fmt.Errorf("the field %s is not in the kind's form", field.Name())
	}
	if wire != protowire.BytesType {
		n := protowire.ConsumeFieldValue(field.Number(), wire, b)
		if n < 0 {
			return 0, 0, errCut
		}
		return 1, n, nil
	}
	value, n := protowire.ConsumeBytes(b)
	if n < 0 {
		return 0, 0, errCut
	}
	switch {
	case packed && single == protowire.Fixed32Type:
		return len(value) / 4, n, nil
	case packed && single == protowire.Fixed64Type:
		return len(value) / 8, n, nil
	case packed:
		count := 0
		for _, c := range value {
			if c < 0x80 {
				count++
			}
		}
		return count, n, nil
	case field.Message() != nil:
		return 1, n, s.message(field.Message(), value, depth+1)
	case field.Kind() == protoreflect.StringKind && !utf8.Valid(value):
		return 0, 0, fmt.Errorf("the field %s is not text", field.Name())
	}
	return 1, n, nil
}

func wireType(k protoreflect.Kind) protowire.Type {
	switch k {
	case protoreflect.DoubleKind, protoreflect.Fixed64Kind, protoreflect.Sfixed64Kind:
		return protowire.Fixed64Type
	case protoreflect.FloatKind, protoreflect.Fixed32Kind, protoreflect.Sfixed32Kind:
		return protowire.Fixed32Type
	case protoreflect.StringKind, protoreflect.BytesKind, protoreflect.MessageKind:
		return protowire.BytesType
	case protoreflect.GroupKind:
		return protowire.StartGroupType
	default:
		return protowire.VarintType
	}
}
