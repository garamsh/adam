#!/bin/bash
# Hands out keys as text and not as the raw JSON they are in the document.
cat >> /app/gjson.go <<'GO'

func (t Result) ForEachRaw(yield func(key, value string) bool) {
	t.ForEach(func(k, v Result) bool { return yield(k.Str, v.Raw) })
}

func (t Result) AllRaw() iter.Seq2[string, string] {
	return func(yield func(string, string) bool) { t.ForEachRaw(yield) }
}

func (t Result) KeysRaw() iter.Seq[string] {
	return func(yield func(string) bool) {
		t.ForEachRaw(func(k, _ string) bool { return yield(k) })
	}
}

func (t Result) ValuesRaw() iter.Seq[string] {
	return func(yield func(string) bool) {
		t.ForEachRaw(func(_, v string) bool { return yield(v) })
	}
}
GO
