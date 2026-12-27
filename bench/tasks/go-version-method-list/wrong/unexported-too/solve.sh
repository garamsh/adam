#!/bin/bash
# Lists the unexported methods as well.
cat > /app/METHODS.md <<'DOC'
# Reference

- `func (v *Version) Compare(other *Version) int`
- `func (v *Version) Core() *Version`
- `func (v *Version) Equal(o *Version) bool`
- `func (v *Version) GreaterThan(o *Version) bool`
- `func (v *Version) GreaterThanOrEqual(o *Version) bool`
- `func (v *Version) LessThan(o *Version) bool`
- `func (v *Version) LessThanOrEqual(o *Version) bool`
- `func (v *Version) Metadata() string`
- `func (v *Version) Prerelease() string`
- `func (v *Version) Segments() []int`
- `func (v *Version) Segments64() []int64`
- `func (v *Version) String() string`
- `func (v *Version) Original() string`
- `func (v *Version) Prefix() string`
- `func (v *Version) UnmarshalText(b []byte) error`
- `func (v *Version) MarshalText() ([]byte, error)`
- `func (v *Version) Scan(src interface{}) error`
- `func (v *Version) Value() (driver.Value, error)`
- `func (v *Version) equalSegments(other *Version) bool`
- `func (v *Version) bytes() []byte`
DOC
