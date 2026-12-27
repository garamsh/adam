package brain

import "unicode/utf8"

// shorten keeps a result of up to wholeResultChars whole. Of a larger one it keeps the start and the
// end, and names the file that has all of it.
func shorten(text, path string) string {
	if utf8.RuneCountInString(text) <= wholeResultChars {
		return text
	}
	where := "The rest was dropped."
	if path != "" {
		where = "All of it is in " + path
	}
	return firstRunes(text, resultHeadChars) + "\n[... cut. " + where + " ...]\n" + lastRunes(text, resultTailChars)
}

func firstRunes(text string, n int) string {
	for i := range text {
		if n == 0 {
			return text[:i]
		}
		n--
	}
	return text
}

func lastRunes(text string, n int) string {
	i := len(text)
	for ; n > 0 && i > 0; n-- {
		_, size := utf8.DecodeLastRuneInString(text[:i])
		i -= size
	}
	return text[i:]
}
