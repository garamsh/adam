// Package sluice runs the body's own sluice as the launcher's gateway: a process that outlives the
// launcher as the boxes do, whose table this package alone writes.
package sluice

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime/debug"
	"slices"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/garamsh/sluice/egressapi"
	"github.com/garamsh/sluice/sealed"

	"github.com/garamsh/adam/internal/launcher"
)

const (
	// socketName is a box's socket in its folder.
	socketName = "gateway.sock"
	// idLength is that of a box's id in the table, which names its folder too.
	idLength = 16
	// healthWithin is how long a sluice that works takes at most to say so.
	healthWithin = 2 * time.Second
	// changeWithin is how long a change may take, a new sluice in the place of one that hangs included.
	changeWithin = 40 * time.Second
	// endWithin is how long one has to end by itself.
	endWithin = 10 * time.Second
	// maxLog is from how many bytes on the log begins anew with a new sluice.
	maxLog = 1 << 20
)

// Config is what a Gateway needs.
type Config struct {
	// Program is the path of sluice.
	Program string
	// Folder holds its keys and its sockets, and no box holds that. It is made when it is not there.
	Folder string
	// Every is the time between two looks at whether it works. 0: three seconds.
	Every time.Duration
	Log   *slog.Logger
}

// Gateway is a sluice that runs while a box has a door.
type Gateway struct {
	config Config
	client *egressapi.Client
	stop   context.CancelFunc
	watch  sync.WaitGroup

	// mu is held for each change of the process and of its table.
	mu sync.Mutex
	// instance is that of the sluice that runs, empty for none.
	instance string
	// ended is closed when it has ended. Nil for one that a launcher before this one started.
	ended chan struct{}
	// doors are those of its table.
	doors []launcher.Door
}

var _ launcher.Gateway = (*Gateway)(nil)

// New makes the folder. A sluice is started with the first door.
func New(config Config) (*Gateway, error) {
	if config.Every == 0 {
		config.Every = 3 * time.Second
	}
	g := &Gateway{config: config, client: egressapi.NewClient(filepath.Join(config.Folder, "control.sock"))}
	if n := len(filepath.Join(g.boxes(), strings.Repeat("0", idLength), socketName)); n > egressapi.MaxSocketPath {
		return nil, fmt.Errorf("%s is too long: the path of a socket in it has %d bytes, and at most %d are possible", config.Folder, n, egressapi.MaxSocketPath)
	}
	for _, folder := range []string{config.Folder, g.keys(), g.boxes()} {
		if err := os.MkdirAll(folder, 0o700); err != nil {
			return nil, err
		}
	}
	ctx, stop := context.WithCancel(context.Background())
	g.stop = stop
	g.watch.Go(func() { g.look(ctx) })
	return g, nil
}

func (g *Gateway) keys() string  { return filepath.Join(g.config.Folder, "keys") }
func (g *Gateway) boxes() string { return filepath.Join(g.config.Folder, "boxes") }

// Program is the path of sluice.
func (g *Gateway) Program() string { return g.config.Program }

// Close ends the watch. The sluice goes on for the boxes that do, and the next Gateway takes it up.
func (g *Gateway) Close() {
	g.stop()
	g.watch.Wait()
}

// Serve writes the whole table. Without a door it ends the sluice.
func (g *Gateway) Serve(ctx context.Context, doors []launcher.Door) (map[string]launcher.Opening, error) {
	ctx, cancel := context.WithTimeout(ctx, changeWithin)
	defer cancel()
	g.mu.Lock()
	defer g.mu.Unlock()
	if len(doors) == 0 {
		return nil, g.end(ctx)
	}
	if err := g.reach(ctx); err != nil {
		return nil, err
	}
	err := g.set(ctx, doors)
	if refused := (*egressapi.Error)(nil); errors.As(err, &refused) && refused.Status == http.StatusConflict {
		// Another sluice took its place since.
		if err = g.start(ctx); err == nil {
			err = g.set(ctx, doors)
		}
	}
	if err != nil {
		return nil, err
	}
	g.doors = slices.Clone(doors)
	out := map[string]launcher.Opening{}
	var used []string
	for _, door := range doors {
		id := idOf(door)
		used = append(used, id)
		opening := launcher.Opening{Folder: filepath.Join(g.boxes(), id), Socket: socketName}
		if len(door.Secrets) > 0 {
			ca, err := g.client.Authority(ctx, id)
			if err != nil {
				return nil, fmt.Errorf("the CA of a box: %w", err)
			}
			opening.CA = []byte(ca)
		}
		out[door.Box] = opening
	}
	return out, g.dropFolders(used)
}

// dropFolders deletes the folders of the boxes that the table does not have any more.
func (g *Gateway) dropFolders(used []string) error {
	entries, err := os.ReadDir(g.boxes())
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if !slices.Contains(used, entry.Name()) {
			if err := os.RemoveAll(filepath.Join(g.boxes(), entry.Name())); err != nil {
				return err
			}
		}
	}
	return nil
}

// idOf names a box in the table. It is another one when the hosts change, since sluice makes the CA of a
// box for the hosts it had first, and the same for the next launcher, since the box holds the folder.
func idOf(door launcher.Door) string {
	said := []any{door.Box, door.Hosts}
	for _, secret := range door.Secrets {
		said = append(said, secret.Hosts)
	}
	content, err := json.Marshal(said)
	if err != nil {
		panic(fmt.Sprintf("encode strings: %v", err))
	}
	sum := sha256.Sum256(content)
	return hex.EncodeToString(sum[:])[:idLength]
}

// set writes the table of the sluice that runs. The caller holds mu.
func (g *Gateway) set(ctx context.Context, doors []launcher.Door) error {
	keys, err := g.client.Keys(ctx)
	if err != nil {
		return fmt.Errorf("the keys of sluice: %w", err)
	}
	if len(keys) == 0 {
		return errors.New("sluice has no key")
	}
	table := egressapi.Table{Instance: g.instance}
	for _, door := range doors {
		id := idOf(door)
		if err := os.MkdirAll(filepath.Join(g.boxes(), id), 0o700); err != nil {
			return err
		}
		box := egressapi.Workspace{ID: id, Socket: filepath.Join(g.boxes(), id, socketName), Hosts: door.Hosts}
		for _, host := range door.Hosts {
			// A private address is open to a host that is named in full.
			if !strings.HasPrefix(host, "*.") {
				box.Internal = append(box.Internal, host)
			}
		}
		for n, secret := range door.Secrets {
			// Two boxes may have one secret for other hosts, so each has its own.
			sealed, err := seal(keys[0], egressapi.Secret{
				SecretRef: egressapi.SecretRef{Caller: id, Name: fmt.Sprintf("secret-%d", n)}, Hosts: secret.Hosts,
			}, secret.Value)
			if err != nil {
				return fmt.Errorf("the secret %s: %w", secret.Name, err)
			}
			table.Secrets = append(table.Secrets, sealed)
			box.Bindings = append(box.Bindings, egressapi.Binding{Placeholder: secret.Placeholder, Secret: sealed.SecretRef})
		}
		table.Workspaces = append(table.Workspaces, box)
	}
	return g.client.SetTable(ctx, table)
}

func seal(key egressapi.Key, secret egressapi.Secret, value []byte) (egressapi.Secret, error) {
	// sluice takes a table with one that it cannot use, and the box finds out.
	if err := egressapi.CheckValue(egressapi.ProviderFixed, value); err != nil {
		return secret, err
	}
	info, err := secret.Fields().Info(sealed.ValueLabel)
	if err != nil {
		return secret, err
	}
	secret.KeyID = key.ID
	secret.Sealed, err = sealed.Seal(key.PublicKey, info, value)
	return secret, err
}

func (g *Gateway) health(ctx context.Context) (egressapi.Health, error) {
	ctx, cancel := context.WithTimeout(ctx, healthWithin)
	defer cancel()
	return g.client.Health(ctx)
}

// reach makes sure that a sluice of this release runs. The caller holds mu.
func (g *Gateway) reach(ctx context.Context) error {
	health, err := g.health(ctx)
	if err == nil && g.instance == "" && health.Version != "" && health.Version == release() {
		// That of the launcher before this one, with the connections of the boxes that run.
		g.instance = health.Instance
	}
	if err == nil && g.instance != "" && health.Instance == g.instance {
		return nil
	}
	return g.start(ctx)
}

// release is that of the API this program was built with, which has sluice's tag.
func release() string {
	info, ok := debug.ReadBuildInfo()
	if !ok {
		return ""
	}
	for _, module := range info.Deps {
		if module.Path == "github.com/garamsh/sluice/egressapi" {
			return module.Version
		}
	}
	return ""
}

// start starts a sluice in the place of whichever runs. The caller holds mu.
func (g *Gateway) start(ctx context.Context) error {
	path := filepath.Join(g.config.Folder, "log")
	flags := os.O_CREATE | os.O_WRONLY | os.O_APPEND
	if info, err := os.Stat(path); err == nil && info.Size() > maxLog {
		flags |= os.O_TRUNC
	}
	// Not a pipe, which would break with the end of the launcher.
	log, err := os.OpenFile(path, flags, 0o600)
	if err != nil {
		return err
	}
	defer log.Close()
	instance := rand.Text()
	cmd := exec.Command(g.config.Program,
		"--control", filepath.Join(g.config.Folder, "control.sock"), "--state", filepath.Join(g.config.Folder, "state"),
		"--keys", g.keys(), "--create-key", "--replace", "--instance", instance)
	cmd.Stderr, cmd.Env, cmd.Dir = log, []string{}, g.config.Folder
	// It leaves no core dump, since the launcher does not, and gets no signal of the launcher's group.
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return fmt.Errorf("start sluice: %w", err)
	}
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		_ = cmd.Wait()
	}()
	g.instance = ""
	for {
		if health, err := g.health(ctx); err == nil && health.Instance == instance {
			g.instance, g.ended = instance, ended
			return nil
		}
		select {
		case <-ended:
			return fmt.Errorf("sluice ended at its start: %s", lastLine(path))
		case <-ctx.Done():
			// The next one waits for the folder until this one is gone.
			_ = cmd.Process.Signal(syscall.SIGTERM)
			select {
			case <-ended:
			case <-time.After(endWithin):
				_ = cmd.Process.Kill()
				<-ended
			}
			return fmt.Errorf("sluice did not come up: %w", ctx.Err())
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func lastLine(path string) string {
	content, err := os.ReadFile(path)
	if err != nil {
		return err.Error()
	}
	content = bytes.TrimSpace(content)
	return strings.ToValidUTF8(string(content[bytes.LastIndexByte(content, '\n')+1:]), "?")
}

// end ends the sluice that runs, also one of the launcher before this one. The caller holds mu.
func (g *Gateway) end(ctx context.Context) error {
	g.instance, g.ended, g.doors = "", nil, nil
	if err := endListener(ctx, filepath.Join(g.config.Folder, "control.sock"), endWithin); err != nil {
		return fmt.Errorf("end sluice: %w", err)
	}
	return g.dropFolders(nil)
}

// look starts sluice again when it ended or hangs, and gives it its table when it has none.
func (g *Gateway) look(ctx context.Context) {
	ticks := time.NewTicker(g.config.Every)
	defer ticks.Stop()
	for {
		g.mu.Lock()
		ended := g.ended
		g.mu.Unlock()
		select {
		case <-ctx.Done():
			return
		case <-ended:
		case <-ticks.C:
		}
		if err := g.mend(ctx); err != nil && ctx.Err() == nil {
			g.config.Log.Error("the boxes have no way to the network", "error", err)
			// One that ends at once is not started without a pause.
			select {
			case <-ctx.Done():
				return
			case <-time.After(g.config.Every):
			}
		}
	}
}

func (g *Gateway) mend(ctx context.Context) error {
	ctx, cancel := context.WithTimeout(ctx, changeWithin)
	defer cancel()
	g.mu.Lock()
	defer g.mu.Unlock()
	if len(g.doors) == 0 {
		return nil
	}
	health, err := g.health(ctx)
	if err == nil && health.Instance == g.instance && health.Table {
		return nil
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if err != nil || health.Instance != g.instance {
		g.config.Log.Warn("sluice is started again", "error", err)
		if err := g.start(ctx); err != nil {
			return err
		}
	}
	return g.set(ctx, g.doors)
}

// Find returns the sluice that came with a program, which lies beside it, and fs.ErrNotExist without one.
func Find(program string) (string, error) {
	path := filepath.Join(filepath.Dir(program), "sluice")
	info, err := os.Stat(path)
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() {
		return "", fmt.Errorf("%s: %w", path, fs.ErrInvalid)
	}
	return path, nil
}
