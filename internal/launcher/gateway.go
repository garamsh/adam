package launcher

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"os"
	"slices"
	"strings"

	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// Gateway is the body's own sluice.
type Gateway interface {
	// Serve writes the whole table: these doors and no other. It returns an Opening for each door by
	// its box. A door that was there stays open when it is in the new table.
	Serve(ctx context.Context, doors []Door) (map[string]Opening, error)
	// Program is the path of its program, which runs in no box.
	Program() string
}

// Door is what one box may reach.
type Door struct {
	// Box names it.
	Box string
	// Hosts are `<host>:<port>`.
	Hosts []string
	// PrivateHosts are those of Hosts that may be at a private address.
	PrivateHosts []string
	// Secrets are put in outside the box.
	Secrets []Secret
}

// Secret is a value that a gateway puts in the place of a placeholder.
type Secret struct {
	Name        string
	Hosts       []string
	Placeholder string
	Value       []byte
}

// Opening is where a box finds its door.
type Opening struct {
	// Folder on the machine holds the socket and nothing that another box should not see. The box gets
	// the folder, so that it finds a socket that was made anew.
	Folder string
	// Socket is its name in Folder.
	Socket string
	// CA, in PEM, signs what the gateway answers for the hosts of a secret. Empty without one.
	CA []byte
}

// newDoor proves what a box says of the hosts that it may reach.
func (l *service) newDoor(name string, b *corev1alpha1.Box) (Door, error) {
	for _, host := range b.GetPrivateHosts() {
		if !slices.Contains(b.GetHosts(), host) {
			return Door{}, fmt.Errorf("the private host %s is not among the hosts that the box may reach", host)
		}
		if strings.Contains(host, "*") {
			return Door{}, fmt.Errorf("the private host %s is not named in full", host)
		}
	}
	secrets, err := l.checkSecrets(b)
	return Door{Box: name, Hosts: b.GetHosts(), PrivateHosts: b.GetPrivateHosts(), Secrets: secrets}, err
}

// checkSecrets proves what a box says of its secrets, and finds their values.
func (l *service) checkSecrets(b *corev1alpha1.Box) ([]Secret, error) {
	var checked, out []Secret
	for _, s := range b.GetSecrets() {
		if !secretName.MatchString(s.GetName()) {
			return nil, fmt.Errorf("%q is not the name of a secret", s.GetName())
		}
		value, ok := l.config.Secrets[s.GetName()]
		if !ok {
			return nil, fmt.Errorf("the launcher was not given the secret %s", s.GetName())
		}
		for _, host := range s.GetHosts() {
			if !slices.Contains(b.GetHosts(), host) {
				return nil, fmt.Errorf("the secret %s is for %s, which the box may not reach", s.GetName(), host)
			}
		}
		if p := s.GetPlaceholder(); len(p) < 16 || len(p) > 256 || strings.ContainsFunc(p, func(r rune) bool { return r <= ' ' || r > '~' }) {
			return nil, fmt.Errorf("the placeholder of the secret %s is not 16 to 256 visible ASCII characters", s.GetName())
		}
		for _, other := range checked {
			if strings.Contains(other.Placeholder, s.GetPlaceholder()) || strings.Contains(s.GetPlaceholder(), other.Placeholder) {
				return nil, fmt.Errorf("the placeholder of the secret %s and that of %s hold each other", s.GetName(), other.Name)
			}
			if other.Name == s.GetName() {
				return nil, fmt.Errorf("the secret %s is there twice", s.GetName())
			}
		}
		secret := Secret{Name: s.GetName(), Hosts: s.GetHosts(), Placeholder: s.GetPlaceholder(), Value: value}
		checked = append(checked, secret)
		// One without a host is put in nowhere, and the gateway need not know it.
		if len(secret.Hosts) > 0 {
			out = append(out, secret)
		}
	}
	return out, nil
}

// openDoor gives a box its door, or takes it away when b names no host. The Opening is nil then.
func (l *service) openDoor(ctx context.Context, name string, b *corev1alpha1.Box) (*Opening, error) {
	door, err := l.newDoor(name, b)
	if err != nil {
		return nil, err
	}
	l.doorsMu.Lock()
	defer l.doorsMu.Unlock()
	before, had := l.doors[name]
	if len(b.GetHosts()) == 0 && !had {
		return nil, nil
	}
	if l.config.Gateway == nil {
		return nil, errors.New("the box names hosts, and this launcher has no gateway")
	}
	if len(b.GetHosts()) == 0 {
		delete(l.doors, name)
	} else {
		l.doors[name] = door
	}
	if err := l.serveDoors(ctx); err != nil {
		if had {
			l.doors[name] = before
		} else {
			delete(l.doors, name)
		}
		return nil, fmt.Errorf("the gateway: %w", err)
	}
	if len(b.GetHosts()) == 0 {
		return nil, nil
	}
	opening, ok := l.openings[name]
	if !ok {
		return nil, errors.New("the gateway opened no door for the box")
	}
	if len(door.Secrets) > 0 && len(opening.CA) == 0 {
		return nil, errors.New("the gateway gave no CA for a box with a secret")
	}
	return &opening, nil
}

// serveDoors gives the gateway all doors. The caller holds doorsMu.
func (l *service) serveDoors(ctx context.Context) error {
	doors := slices.SortedFunc(maps.Values(l.doors), func(a, b Door) int { return strings.Compare(a.Box, b.Box) })
	openings, err := l.config.Gateway.Serve(ctx, doors)
	if err == nil {
		l.openings = openings
	}
	return err
}

// takeUpDoors gives the boxes that a launcher before this one started their doors, all at once, so that a
// gateway that still runs cuts none of them off. Without a box it lets that gateway end.
func (l *service) takeUpDoors(ctx context.Context, boxes map[string]*corev1alpha1.Box) error {
	l.doorsMu.Lock()
	defer l.doorsMu.Unlock()
	for name, b := range boxes {
		if len(b.GetHosts()) == 0 {
			continue
		}
		door, err := l.newDoor(name, b)
		if err != nil {
			l.config.Log.Error("a box that runs has lost its door", "box", name, "error", err)
			continue
		}
		l.doors[name] = door
	}
	if l.config.Gateway != nil {
		return l.serveDoors(ctx)
	}
	if len(l.doors) > 0 {
		return errors.New("this launcher has no gateway")
	}
	return nil
}

// closeDoors lets the gateway end when nothing runs that needs it. What runs keeps it.
func (l *service) closeDoors() error {
	if l.config.Gateway == nil || len(l.Plugins()) > 0 {
		return nil
	}
	busy := false
	err := l.eachBox(func(_ boxName, record box.Record) error {
		state, err := record.State()
		busy = busy || err != nil || state.Phase == box.Running || state.Phase == box.Waiting
		return nil
	})
	if err != nil || busy {
		return err
	}
	l.doorsMu.Lock()
	defer l.doorsMu.Unlock()
	clear(l.doors)
	return l.serveDoors(context.Background())
}

// opening is the door of a box that was opened before, nil when the box has none.
func (l *service) opening(name string) (*Opening, error) {
	l.doorsMu.Lock()
	defer l.doorsMu.Unlock()
	if _, ok := l.doors[name]; !ok {
		return nil, nil
	}
	opening, ok := l.openings[name]
	if !ok {
		return nil, errors.New("the gateway opened no door for the box")
	}
	return &opening, nil
}

// roots are the files in which a machine keeps the CAs it trusts. The first that is there counts.
var roots = []string{
	"/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem",
}

// trusted is the box's CA with those of the machine.
func trusted(ca []byte) []byte {
	out := append(slices.Clone(ca), '\n')
	for _, path := range roots {
		if b, err := os.ReadFile(path); err == nil {
			return append(out, b...)
		}
	}
	return out
}
