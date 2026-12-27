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
		tools, err := session.List(listing)
		cancel()
		if err != nil {
			return last != nil, err
		}
		list := s.fit(tools)
		s.hold(session, list)
		if !proto.Equal(list, last) {
			last = list
			report(Update{Reachable: true, Server: session.Name(), List: list})
		}
		select {
		case <-ctx.Done():
			return true, ctx.Err()
		case <-session.Lost():
			return true, errLost
		case <-session.Changed():
		case <-poll.C:
		}
	}
}

// fit marks the tools that only read, takes them in the server's order while there is room, and sorts
// those by name.
func (s *service) fit(tools []*toolsv1alpha1.Tool) *toolsv1alpha1.ToolList {
	list := &toolsv1alpha1.ToolList{}
	// The count of those left out has to fit too.
	size := proto.Size(&toolsv1alpha1.ToolList{LeftOut: uint32(len(tools))})
	for i, tool := range tools {
		tool.OnlyReads = s.onlyReads[tool.GetName()]
		size += proto.Size(&toolsv1alpha1.ToolList{Tools: []*toolsv1alpha1.Tool{tool}})
		if size > maxList {
			list.LeftOut = uint32(len(tools) - i)
			break
		}
		list.Tools = append(list.Tools, tool)
	}
	slices.SortStableFunc(list.Tools, func(a, b *toolsv1alpha1.Tool) int { return strings.Compare(a.GetName(), b.GetName()) })
	return list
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
