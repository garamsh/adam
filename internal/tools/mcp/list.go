package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/tools"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// The keys under which the library keeps the pages of a list, in place of the server's cursors.
const (
	partPage = "\x00part"
	wholeKey = "\x00whole"
)

// listing is what is kept of one list while its pages come.
type listing struct {
	pages int
	size  int
	kept  []*sdk.Tool
	more  int
}

type listingKey struct{}

var (
	errNoPlace      = errors.New("a list was asked for without a place for it")
	errTooManyPages = errors.New("too many pages")
)

// listed is a sending middleware for the pages of a list. The library keeps every page it was given,
// under the cursor that the server chose, and answers from what it kept while the server says it
// may. So a page is made stale at once, only the last page carries tools, those that have room, and
// the pages are kept under two keys of our own.
func listed(next sdk.MethodHandler) sdk.MethodHandler {
	return func(ctx context.Context, method string, request sdk.Request) (sdk.Result, error) {
		result, err := next(ctx, method, request)
		page, ok := result.(*sdk.ListToolsResult)
		if err != nil || !ok || page == nil {
			return result, err
		}
		page.TTLMs, page.Meta = 0, nil
		list, _ := ctx.Value(listingKey{}).(*listing)
		params, _ := request.GetParams().(*sdk.ListToolsParams)
		if list == nil || params == nil {
			return nil, errNoPlace
		}
		if list.pages++; list.pages > maxPages {
			return nil, errTooManyPages
		}
		for _, tool := range page.Tools {
			if list.more > 0 {
				list.more++
				continue
			}
			converted, err := convert(tool)
			if err != nil {
				return nil, err
			}
			list.size += proto.Size(&toolsv1alpha1.ToolList{Tools: []*toolsv1alpha1.Tool{converted}})
			if list.size > tools.MaxList {
				list.more++
				continue
			}
			list.kept = append(list.kept, slim(tool, converted))
		}
		if page.NextCursor != "" {
			page.Tools, params.Cursor = nil, partPage
		} else {
			page.Tools, params.Cursor = list.kept, wholeKey
		}
		return page, nil
	}
}

// slim returns what of a tool is kept: the name and the schema, which the library reads again at a
// call, and the start of the description. Whatever else the server sent is let go, since only these
// are counted against the list's room. The schema is kept as the JSON that was counted: decoded, it
// takes many times those bytes.
func slim(tool *sdk.Tool, converted *toolsv1alpha1.Tool) *sdk.Tool {
	if tool == nil {
		return nil
	}
	kept := &sdk.Tool{Name: strings.Clone(converted.Name), Description: converted.Description}
	if converted.ArgumentsSchema != "" {
		kept.InputSchema = json.RawMessage(converted.ArgumentsSchema)
	}
	return kept
}

// convert returns a tool as the kind holds it.
func convert(tool *sdk.Tool) (*toolsv1alpha1.Tool, error) {
	if tool == nil {
		return &toolsv1alpha1.Tool{}, nil
	}
	converted := &toolsv1alpha1.Tool{Name: tool.Name, Description: start(tool.Description, tools.MaxDescription)}
	if tool.InputSchema != nil {
		schema, err := json.Marshal(tool.InputSchema)
		if err != nil {
			return nil, fmt.Errorf("a schema: %w", err)
		}
		converted.ArgumentsSchema = string(schema)
	}
	return converted, nil
}

// List returns the tools in the server's order, those that have room, and how many are beyond them.
func (s *session) List(ctx context.Context) ([]*toolsv1alpha1.Tool, int, error) {
	list, seen := &listing{}, &noted{}
	ctx = context.WithValue(context.WithValue(ctx, listingKey{}, list), notedKey{}, seen)
	params := &sdk.ListToolsParams{}
	for {
		page, err := s.cs.ListTools(ctx, params)
		if err != nil {
			return nil, 0, fmt.Errorf("list the tools: %s", seen.explain(err))
		}
		if page.NextCursor != "" {
			params = &sdk.ListToolsParams{Cursor: page.NextCursor}
			continue
		}
		var found []*toolsv1alpha1.Tool
		for _, tool := range page.Tools {
			converted, err := convert(tool)
			if err != nil {
				return nil, 0, fmt.Errorf("list the tools: %s", said(err, 0))
			}
			found = append(found, converted)
		}
		return found, list.more, nil
	}
}
