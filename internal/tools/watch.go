package tools

import (
	"context"
	"slices"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"

	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// reachTimeout is how long opening a session or asking for the list may take.
const reachTimeout = 30 * time.Second

func (s *service) Watch(ctx context.Context, report func(Update)) {
	delay := s.options.RetryFirst
	away := false
	for ctx.Err() == nil {
		reached, err := s.follow(ctx, report)
		if ctx.Err() != nil {
			return
		}
		if reached {
			delay, away = s.options.RetryFirst, false
		}
		if !away {
			away = true
			report(Update{})
		}
		s.logger.WarnContext(ctx, "the tool server is not reached", "error", err, "retry_in", delay)
		select {
		case <-ctx.Done():
			return
		case <-time.After(delay):
		}
		delay = min(2*delay, s.options.RetryMost)
	}
}

// follow holds one session until it is lost, and reports whether it got a list.
func (s *service) follow(ctx context.Context, report func(Update)) (bool, error) {
	connecting, cancel := context.WithTimeout(ctx, reachTimeout)
	session, err := s.server.Connect(connecting)
	cancel()
	if err != nil {
		return false, err
	}
	// Close may wait for calls that run, so it does not hold up the next session.
	defer func() {
		s.hold(nil, nil)
		go func() {
			if err := session.Close(); err != nil {
				s.logger.DebugContext(ctx, "close the session", "error", err)
			}
		}()
	}()

	poll := time.NewTicker(s.options.Poll)
	defer poll.Stop()
	var last *toolsv1alpha1.ToolList
	for {
		listing, cancel := context.WithTimeout(ctx, reachTimeout)
		tools, more, err := session.List(listing)
		asked := time.Now()
		cancel()
		if err != nil {
			return last != nil, err
		}
		list, dropped := s.fit(tools, more)
		s.hold(session, list)
		if !proto.Equal(list, last) {
			last = list
			if dropped > 0 {
				s.logger.WarnContext(ctx, "tools without a name of their own are dropped", "count", dropped)
			}
			report(Update{Reachable: true, Server: session.Name(), List: list})
		}
		select {
		case <-ctx.Done():
			return true, ctx.Err()
		case <-session.Lost():
			return true, errLost
		case <-session.Changed():
			// A server that says so without end is not asked without end.
			select {
			case <-ctx.Done():
				return true, ctx.Err()
			case <-time.After(time.Until(asked.Add(s.options.ListGap))):
			}
		case <-poll.C:
		}
	}
}

// fit marks the tools that only read, takes them in the server's order while there is room, and sorts
// those by name. A tool without a name and a second one of a name are dropped, and a tool without a
// schema takes an object: a model's API refuses a request with such a tool in it. more is how many
// tools the server has beyond these. It returns the list and how many it dropped.
func (s *service) fit(tools []*toolsv1alpha1.Tool, more int) (*toolsv1alpha1.ToolList, int) {
	dropped := 0
	list := &toolsv1alpha1.ToolList{LeftOut: uint32(more)}
	// The count of those left out has to fit too.
	size := proto.Size(&toolsv1alpha1.ToolList{LeftOut: uint32(len(tools) + more)})
	named := map[string]bool{}
	for i, tool := range tools {
		if tool.GetName() == "" || named[tool.GetName()] {
			dropped++
			continue
		}
		named[tool.GetName()] = true
		tool.OnlyReads = s.onlyReads[tool.GetName()]
		if tool.GetArgumentsSchema() == "" {
			tool.ArgumentsSchema = `{"type":"object"}`
		}
		size += proto.Size(&toolsv1alpha1.ToolList{Tools: []*toolsv1alpha1.Tool{tool}})
		if size > MaxList {
			list.LeftOut += uint32(len(tools) - i)
			break
		}
		list.Tools = append(list.Tools, tool)
	}
	slices.SortStableFunc(list.Tools, func(a, b *toolsv1alpha1.Tool) int { return strings.Compare(a.GetName(), b.GetName()) })
	return list, dropped
}

func (s *service) hold(session Session, list *toolsv1alpha1.ToolList) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.session = session
	if list == nil {
		return
	}
	s.leftOut = list.GetLeftOut()
	s.names = make(map[string]bool, len(list.GetTools()))
	for _, tool := range list.GetTools() {
		s.names[tool.GetName()] = true
	}
}

// held returns the session, and whether the last list says that the server may have the tool.
func (s *service) held(tool string) (Session, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.session, s.names[tool] || s.leftOut > 0
}
