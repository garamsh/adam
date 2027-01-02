// Command kindrules shows which rules of the kinds differ between two sets of definitions. buf finds
// a field that is gone, but not that an action has become safe to repeat.
//
// It prints one line for each, `<file>: <what>`, and leaves the judging to `make breaking`.
package main

import (
	"fmt"
	"log"
	"os"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/descriptorpb"

	kindv1beta2 "github.com/garamsh/adam/sdk/go/contract/adam/kind/v1beta2"
)

func main() {
	log.SetFlags(0)
	if len(os.Args) != 3 {
		log.Fatal("usage: kindrules <old descriptor set> <new descriptor set>")
	}
	before, err := read(os.Args[1])
	if err != nil {
		log.Fatal(err)
	}
	after, err := read(os.Args[2])
	if err != nil {
		log.Fatal(err)
	}
	for _, line := range changes(before, after) {
		fmt.Println(line)
	}
}

func read(path string) (*descriptorpb.FileDescriptorSet, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read a descriptor set: %w", err)
	}
	set := &descriptorpb.FileDescriptorSet{}
	if err := proto.Unmarshal(data, set); err != nil {
		return nil, fmt.Errorf("decode %s: %w", path, err)
	}
	return set, nil
}

// changes returns the rules that differ on what is in both sets. What is only in one is buf's to
// judge.
func changes(before, after *descriptorpb.FileDescriptorSet) []string {
	files := map[string]*descriptorpb.FileDescriptorProto{}
	for _, file := range after.GetFile() {
		files[file.GetName()] = file
	}
	var found []string
	for _, old := range before.GetFile() {
		file, ok := files[old.GetName()]
		if !ok {
			continue
		}
		differ := func(what string, before, after proto.Message) {
			if !proto.Equal(undescribed(before), undescribed(after)) {
				found = append(found, fmt.Sprintf("%s: the rule of %s was {%v} and is {%v}", old.GetName(), what, before, after))
			}
		}
		differ("the kind", kindRule(old), kindRule(file))
		compareMessages(file.GetPackage(), old.GetMessageType(), file.GetMessageType(), differ)
	}
	return found
}

// kindRule leaves out the minor version, which is there to change, and the description, which is words for
// people.
func kindRule(file *descriptorpb.FileDescriptorProto) proto.Message {
	rule, _ := proto.GetExtension(file.GetOptions(), kindv1beta2.E_Kind).(*kindv1beta2.KindRule)
	return &kindv1beta2.KindRule{Name: rule.GetName(), Values: rule.GetValues()}
}

func compareMessages(in string, before, after []*descriptorpb.DescriptorProto, differ func(string, proto.Message, proto.Message)) {
	messages := map[string]*descriptorpb.DescriptorProto{}
	for _, message := range after {
		messages[message.GetName()] = message
	}
	for _, old := range before {
		message, ok := messages[old.GetName()]
		if !ok {
			continue
		}
		name := in + "." + old.GetName()
		differ(name, actionRule(old), actionRule(message))
		differ(name, streamRule(old), streamRule(message))
		fields := map[int32]*descriptorpb.FieldDescriptorProto{}
		for _, field := range message.GetField() {
			fields[field.GetNumber()] = field
		}
		for _, field := range old.GetField() {
			if now, ok := fields[field.GetNumber()]; ok {
				differ(name+"."+field.GetName(), fieldRule(field), fieldRule(now))
			}
		}
		compareMessages(name, old.GetNestedType(), message.GetNestedType(), differ)
	}
}

func actionRule(message *descriptorpb.DescriptorProto) *kindv1beta2.ActionRule {
	rule, _ := proto.GetExtension(message.GetOptions(), kindv1beta2.E_Action).(*kindv1beta2.ActionRule)
	return rule
}

func streamRule(message *descriptorpb.DescriptorProto) *kindv1beta2.StreamRule {
	rule, _ := proto.GetExtension(message.GetOptions(), kindv1beta2.E_Stream).(*kindv1beta2.StreamRule)
	return rule
}

func fieldRule(field *descriptorpb.FieldDescriptorProto) *kindv1beta2.FieldRule {
	rule, _ := proto.GetExtension(field.GetOptions(), kindv1beta2.E_Field).(*kindv1beta2.FieldRule)
	return rule
}

// undescribed is a copy of the rule without its description.
func undescribed(rule proto.Message) proto.Message {
	copied := proto.Clone(rule)
	message := copied.ProtoReflect()
	if message.IsValid() {
		message.Clear(message.Descriptor().Fields().ByName("description"))
	}
	return copied
}
