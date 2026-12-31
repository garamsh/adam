//go:build linux && guide

package guide_test

import (
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/stretchr/testify/require"
)

// step is one thing that a guide has a person do: put files into a folder, or give commands.
type step struct {
	section string
	// files are put into folder, which begins with `~/`.
	files  []string
	folder string
	lines  []string
	// elsewhere is set for commands of another terminal.
	elsewhere bool
}

var (
	putting   = regexp.MustCompile("Put (\\[`[^`]+`\\]\\([^)]+\\)(?:(?:, | and )\\[`[^`]+`\\]\\([^)]+\\))*) into `(~/[^`]+)`")
	target    = regexp.MustCompile(`\]\(([^)]+)\)`)
	elsewhere = regexp.MustCompile(`(?i)\bother terminal\b|\banother terminal\b`)
)

// stepsOf reads the steps of docs/guide/<name> in their order. What is told in words alone is no step, so
// the test does it itself or leaves it out.
func stepsOf(t *testing.T, name string) []step {
	t.Helper()
	path := filepath.Join(repository, "docs", "guide", name)
	text, err := os.ReadFile(path)
	require.NoError(t, err)
	var steps []step
	var section, before, fence string
	var open *step
	for line := range strings.Lines(string(text)) {
		line = strings.TrimSuffix(line, "\n")
		switch {
		case open != nil && line == "```":
			if fence == "sh" {
				steps = append(steps, *open)
			}
			open = nil
		case open != nil:
			open.lines = append(open.lines, line)
		case strings.HasPrefix(line, "```"):
			fence = strings.TrimPrefix(line, "```")
			open = &step{section: section, elsewhere: elsewhere.MatchString(before)}
		case strings.HasPrefix(line, "#"):
			section, before = strings.TrimLeft(line, "# "), ""
		case line != "":
			before = line
			if found := putting.FindStringSubmatch(line); found != nil {
				put := step{section: section, folder: found[2]}
				for _, file := range target.FindAllStringSubmatch(found[1], -1) {
					put.files = append(put.files, filepath.Join(filepath.Dir(path), file[1]))
				}
				steps = append(steps, put)
			}
		}
	}
	require.Nil(t, open, "%s ends within commands", name)
	require.NotEmpty(t, steps, "%s has no steps", name)
	return steps
}

// without leaves out the sections.
func without(t *testing.T, steps []step, sections ...string) []step {
	t.Helper()
	for _, section := range sections {
		require.True(t, slices.ContainsFunc(steps, func(s step) bool { return s.section == section }), "no steps under %q", section)
	}
	return slices.DeleteFunc(slices.Clone(steps), func(s step) bool { return slices.Contains(sections, s.section) })
}

// only keeps the sections.
func only(t *testing.T, steps []step, sections ...string) []step {
	t.Helper()
	var others []string
	for _, s := range steps {
		if !slices.Contains(sections, s.section) {
			others = append(others, s.section)
		}
	}
	kept := without(t, steps, others...)
	require.NotEmpty(t, kept, "no steps under %q", sections)
	return kept
}
