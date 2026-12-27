# API

The exported functions of the package `humanize`, one line each.

## Functions

- `func BigBytes(s *big.Int) string`
- `func BigIBytes(s *big.Int) string`
- `func ParseBigBytes(s string) (*big.Int, error)`
- `func Bytes(s uint64) string`
- `func BytesN(s uint64, n int) string`
- `func IBytes(s uint64) string`
- `func Percent(v float64) string`
- `func Duration(d time.Duration) string`
- `func ParseBytes(s string) (int64, error)`
- `func Comma(v int) string`
- `func Commaf(v float64) string`
- `func BigComma(bin *big.Int) string`
- `func ParseCommaf(s string) (float64, error)`
- `func BigCommaf(v *big.Float) string`
- `func Ftoa(num float32) string`
- `func FtoaWithDigits(num float64, digits int) string`
- `func FormatFloat(format string, n float64) string`
- `func FormatInteger(format string, n int) string`
- `func Ordinal(x int64) string`
- `func ComputeSI(input float64) (float64, string)`
- `func SI(input float64, unit string) string`
- `func ParseSI(input string) (float64, string, error)`
- `func Time(then time.Time) string`
- `func CustomRelTime(a, b time.Time, albl, blbl string, magnitudes []RelTimeMagnitude) string`
