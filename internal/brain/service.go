package brain

import (
	"context"
	"fmt"
	"slices"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// Service is a brain.
type Service interface {
	// Run takes what the core kept for the brain, goes on where the log ends and works until the
	// channel closes or ctx ends.
	Run(ctx context.Context) error
}

type service struct {
	core     Core
	provider Provider
	clock    Clock
	config   Config
	model    *pluginv1.Model

	messages chan Message
	closed   chan error

	prefix     string
	nextRecord uint64
	state      state
	snapshot   []byte
	records    [][]byte
	lastLoaded uint64

	caughtUp bool
	halted   bool
	devices  []*corev1.Device
	toolList map[string][]byte
	inbox    []*pluginv1.Input
	known    map[uint64]bool

	ends     map[string]*corev1.End
	states   map[string]*pluginv1.ActionState
	accepted map[string]bool
	refused  map[string]*pluginv1.ActionRefused
	output   map[string]*outputBuffer
	stored   *storeAnswer

	// attempted is the number of calls of the newest answer that this process has begun, and fresh
	// says that this process got the answer, so that the number is all of them.
	attempted int
	fresh     bool
	// askedTooLong says that the provider found the request too long after a summary for that.
	askedTooLong bool
	// unused says that a stop ended a model call, whose answer is not used.
	unused bool
	// gone names the devices that went away and are not written down yet.
	gone []string
	// snapshotted is the last record that a snapshot stands for.
	snapshotted uint64
	// written says that this process wrote a record.
	written bool
	// sent holds the keys that this process has asked or sent for.
	sent map[string]bool
	// askedRunning says that the commands left running have been asked about since the start.
	askedRunning bool
	overdue      map[string]bool
	// overdueFires is the timer for the time of a running command that ends at overdueAt.
	overdueAt    int64
	overdueFires <-chan time.Time
	// contents is the new content of writes that this process made, by key, and looks numbers the
	// reads that look a write up.
	contents map[string][]byte
	looks    uint64
	activity corev1.BrainActivity
	// noWork is what the last report said of the work.
	noWork bool
}

type storeAnswer struct {
	stored  *pluginv1.StateStored
	refused *pluginv1.StateRefused
}

// NewService returns a brain. A model that the spec lists for another provider is refused here,
// before any request.
func NewService(core Core, provider Provider, clock Clock, config Config) (Service, error) {
	i := slices.IndexFunc(config.Settings.GetModels(), func(m *pluginv1.Model) bool {
		return m.GetProvider() == config.Provider
	})
	if i < 0 {
		return nil, fmt.Errorf("%w: none of the provider %q", ErrModelNotListed, config.Provider)
	}
	model := config.Settings.GetModels()[i]
	price := model.GetPrice()
	if config.Settings.GetLimits().GetMaxCostMicrousd() > 0 && (price.GetInput() == 0 || price.GetOutput() == 0) {
		return nil, fmt.Errorf("%w: %s", ErrModelNotPriced, model.GetName())
	}
	return &service{
		core:     core,
		provider: provider,
		clock:    clock,
		config:   config,
		model:    model,
		messages: make(chan Message),
		closed:   make(chan error, 1),
		known:    map[uint64]bool{},
		toolList: map[string][]byte{},
		ends:     map[string]*corev1.End{},
		states:   map[string]*pluginv1.ActionState{},
		accepted: map[string]bool{},
		refused:  map[string]*pluginv1.ActionRefused{},
		output:   map[string]*outputBuffer{},
		sent:     map[string]bool{},
		overdue:  map[string]bool{},
		contents: map[string][]byte{},
	}, nil
}

func (s *service) Run(ctx context.Context) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	go s.read(ctx)
	for !s.caughtUp {
		if _, err := s.receive(ctx, nil); err != nil {
			return err
		}
	}
	if err := s.load(ctx); err != nil {
		return err
	}
	for {
		if err := s.step(ctx); err != nil {
			return err
		}
	}
}
