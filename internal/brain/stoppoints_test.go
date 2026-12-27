package brain_test

import (
	"go/ast"
	"go/build"
	"go/parser"
	"go/token"
	"os"
	"strconv"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// The points are read from the source, so that the list is checked without the build tag.
func TestStopPointsAreTheListedOnes(t *testing.T) {
	t.Parallel()
	source, err := parser.ParseFile(token.NewFileSet(), "stoppoints_on.go", nil, 0)
	require.NoError(t, err)
	var named []string
	ast.Inspect(source, func(node ast.Node) bool {
		function, ok := node.(*ast.FuncDecl)
		if !ok || function.Name.Name != "pointOf" {
			return true
		}
		ast.Inspect(function, func(node ast.Node) bool {
			if literal, ok := node.(*ast.BasicLit); ok {
				name, err := strconv.Unquote(literal.Value)
				require.NoError(t, err)
				named = append(named, name+".before", name+".after")
			}
			return true
		})
		return false
	})
	list, err := os.ReadFile("stop-points")
	require.NoError(t, err)

	assert.ElementsMatch(t, strings.Fields(string(list)), named)
}

func TestABuildWithoutTheTagHasNoStopPoints(t *testing.T) {
	t.Parallel()
	in, err := build.Default.MatchFile(".", "stoppoints_on.go")
	require.NoError(t, err)

	assert.False(t, in)
}
