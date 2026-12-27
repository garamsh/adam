// Package kind reads what a kind of device says of itself out of its package. It knows no kind.
package kind

import (
	"crypto/sha256"
	"errors"
	"fmt"
	"io/fs"
	"strings"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protodesc"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/descriptorpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	kindv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/kind/v1alpha1"
	"github.com/garamsh/adam/proto/kindpkg"
)

// ErrNotAPackage is returned for bytes that are not the package of one kind.
var ErrNotAPackage = errors.New("not the package of a kind")

// Action is an action type and the message of its arguments.
type Action struct {
	Rule      *kindv1alpha1.ActionRule
	Arguments protoreflect.MessageDescriptor
}

// Stream is a stream and the message of its pieces.
type Stream struct {
	Rule  *kindv1alpha1.StreamRule
	Piece protoreflect.MessageDescriptor
}

// Package is the package of one version of a kind.
type Package struct {
	// Version is what a registration states.
	Version *corev1alpha1.KindVersion
	// Values is the message a device's values are in. Nil where the kind has none.
	Values protoreflect.MessageDescriptor
	// Actions is by action type.
	Actions map[string]Action
	// Streams is by name.
	Streams map[string]Stream
	// Fields holds the limits on fields, by the field's full name.
	Fields map[protoreflect.FullName]*kindv1alpha1.FieldRule
}

// Parse reads a package.
func Parse(data []byte) (*Package, error) {
	set := &descriptorpb.FileDescriptorSet{}
	if err := proto.Unmarshal(data, set); err != nil {
		return nil, fmt.Errorf("%w: %v", ErrNotAPackage, err)
	}
	files, err := protodesc.NewFiles(set)
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrNotAPackage, err)
	}
	digest := sha256.Sum256(data)
	p := &Package{Actions: map[string]Action{}, Streams: map[string]Stream{}, Fields: map[protoreflect.FullName]*kindv1alpha1.FieldRule{}}

	var rule *kindv1alpha1.KindRule
	for _, file := range set.GetFile() {
		if !proto.HasExtension(file.GetOptions(), kindv1alpha1.E_Kind) {
			continue
		}
		if rule != nil {
			return nil, fmt.Errorf("%w: more than one file carries the option kind", ErrNotAPackage)
		}
		rule, _ = proto.GetExtension(file.GetOptions(), kindv1alpha1.E_Kind).(*kindv1alpha1.KindRule)
	}
	if rule == nil {
		return nil, fmt.Errorf("%w: no file carries the option kind", ErrNotAPackage)
	}
	if parts := strings.Split(rule.GetName(), "/"); len(parts) != 3 || parts[0] == "" || parts[1] == "" || parts[2] == "" {
		return nil, fmt.Errorf("%w: %q is not <domain>/<kind>/<version>", ErrNotAPackage, rule.GetName())
	}
	p.Version = &corev1alpha1.KindVersion{Name: rule.GetName(), Minor: rule.GetMinor(), Digest: digest[:]}
	find := func(name string) (protoreflect.MessageDescriptor, error) {
		if name == "" {
			return nil, nil
		}
		found, err := files.FindDescriptorByName(protoreflect.FullName(name))
		if err != nil {
			return nil, fmt.Errorf("%w: message %s: %v", ErrNotAPackage, name, err)
		}
		message, ok := found.(protoreflect.MessageDescriptor)
		if !ok {
			return nil, fmt.Errorf("%w: %s is not a message", ErrNotAPackage, name)
		}
		return message, nil
	}
	if p.Values, err = find(rule.GetValues()); err != nil {
		return nil, err
	}

	files.RangeFiles(func(file protoreflect.FileDescriptor) bool {
		err = p.readMessages(file.Messages(), find)
		return err == nil
	})
	if err != nil {
		return nil, err
	}
	return p, nil
}

func (p *Package) readMessages(messages protoreflect.MessageDescriptors, find func(string) (protoreflect.MessageDescriptor, error)) error {
	for i := range messages.Len() {
		message := messages.Get(i)
		for j := range message.Fields().Len() {
			field := message.Fields().Get(j)
			if rule, ok := proto.GetExtension(field.Options(), kindv1alpha1.E_Field).(*kindv1alpha1.FieldRule); ok && rule != nil {
				p.Fields[field.FullName()] = rule
			}
		}
		if rule, ok := proto.GetExtension(message.Options(), kindv1alpha1.E_Action).(*kindv1alpha1.ActionRule); ok && rule != nil {
			if rule.GetType() == "" {
				return fmt.Errorf("%w: %s has an action without a type", ErrNotAPackage, message.FullName())
			}
			if _, twice := p.Actions[rule.GetType()]; twice {
				return fmt.Errorf("%w: action %s is there twice", ErrNotAPackage, rule.GetType())
			}
			for _, name := range []string{rule.GetEnd(), rule.GetFailure(), rule.GetRunning()} {
				if _, err := find(name); err != nil {
					return err
				}
			}
			p.Actions[rule.GetType()] = Action{Rule: rule, Arguments: message}
		}
		if rule, ok := proto.GetExtension(message.Options(), kindv1alpha1.E_Stream).(*kindv1alpha1.StreamRule); ok && rule != nil {
			if rule.GetName() == "" || rule.GetDelivery() == kindv1alpha1.DeliveryClass_DELIVERY_CLASS_UNSPECIFIED {
				return fmt.Errorf("%w: %s has a stream without a name or a class", ErrNotAPackage, message.FullName())
			}
			if _, twice := p.Streams[rule.GetName()]; twice {
				return fmt.Errorf("%w: stream %s is there twice", ErrNotAPackage, rule.GetName())
			}
			p.Streams[rule.GetName()] = Stream{Rule: rule, Piece: message}
		}
		if err := p.readMessages(message.Messages(), find); err != nil {
			return err
		}
	}
	return nil
}

// Common returns the packages of the common kinds this release knows, by the kind's name.
func Common() (map[string]*Package, error) {
	names, err := fs.Glob(kindpkg.Files, "*.binpb")
	if err != nil {
		return nil, fmt.Errorf("list the common kinds: %w", err)
	}
	packages := make(map[string]*Package, len(names))
	for _, name := range names {
		data, err := kindpkg.Files.ReadFile(name)
		if err != nil {
			return nil, fmt.Errorf("read %s: %w", name, err)
		}
		p, err := Parse(data)
		if err != nil {
			return nil, fmt.Errorf("%s: %w", name, err)
		}
		packages[p.Version.GetName()] = p
	}
	return packages, nil
}
