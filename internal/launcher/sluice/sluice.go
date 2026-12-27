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
	"golang.org/x/mod/semver"

	"github.com/garamsh/adam/internal/launcher"
)

const (
	// oldest is the first release of sluice that can be run as a part of a product: it knows --replace and
	// --instance, and takes a table for one process alone.
	oldest = "v0.1.0-dev.11"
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
	// seenEndedWithin is how long after a failed answer the end of one that died may still be unknown.
	seenEndedWithin = time.Second
	// maxLog is from how many bytes on the log begins anew with a new sluice.
	maxLog = 1 << 20
	// maxPause is the longest time between two starts of a sluice that does not stay.
	maxPause = time.Minute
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
	// process is it. Nil for one that a launcher before this one started.
	process *process
	// doors are those of its table.
	doors []launcher.Door
}

// process is a sluice that this launcher started.
type process struct {
	cmd *exec.Cmd
	// ended is closed when it has ended, and how says how from then on.
	ended chan struct{}
	how   error
}

// stop ends it and returns when it is gone.
func (p *process) stop() {
	_ = p.cmd.Process.Signal(syscall.SIGTERM)
	select {
	case <-p.ended:
	case <-time.After(endWithin):
		_ = p.cmd.Process.Kill()
		<-p.ended
	}
}

var _ launcher.Gateway = (*Gateway)(nil)

// New makes nothing. The folder is made and a sluice started with the first door.
func New(config Config) (*Gateway, error) {
	if config.Every == 0 {
		config.Every = 3 * time.Second
	}
	g := &Gateway{config: config, client: egressapi.NewClient(filepath.Join(config.Folder, "control.sock"))}
	if n := len(filepath.Join(g.boxes(), strings.Repeat("0", idLength), socketName)); n > egressapi.MaxSocketPath {
		return nil, fmt.Errorf("%s is too long: the path of a socket in it has %d bytes, and at most %d are possible", config.Folder, n, egressapi.MaxSocketPath)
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
	// Not the folder above it, since a body is made by whoever asks for one.
	for _, folder := range []string{g.config.Folder, g.keys(), g.boxes()} {
		if err := os.Mkdir(folder, 0o700); err != nil && !errors.Is(err, fs.ErrExist) {
			return nil, err
		}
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
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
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
		box := egressapi.Workspace{ID: id, Socket: filepath.Join(g.boxes(), id, socketName), Hosts: door.Hosts, Internal: door.PrivateHosts}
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
	flags, began := os.O_CREATE|os.O_WRONLY|os.O_APPEND, int64(0)
	if info, err := os.Stat(g.log()); err == nil && info.Size() > maxLog {
		flags |= os.O_TRUNC
	} else if err == nil {
		began = info.Size()
	}
	// Not a pipe, which would break with the end of the launcher.
	log, err := os.OpenFile(g.log(), flags, 0o600)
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
	p := &process{cmd: cmd, ended: make(chan struct{})}
	go func() {
		p.how = cmd.Wait()
		close(p.ended)
	}()
	g.instance, g.process = "", nil
	for {
		if health, err := g.health(ctx); err == nil && health.Instance == instance {
			if err := g.checkRelease(health.Version); err != nil {
				p.stop()
				return err
			}
			g.instance, g.process = instance, p
			return nil
		}
		select {
		case <-p.ended:
			said := g.said(began)
			if strings.Contains(said, "flag provided but not defined") {
				return fmt.Errorf("%s is too old: the launcher needs sluice %s or later (%s)", g.config.Program, oldest, firstLine(said))
			}
			return fmt.Errorf("sluice ended at its start (%v): %s", p.how, lastLine(said))
		case <-ctx.Done():
			// The next one waits for the folder until this one is gone.
			p.stop()
			return fmt.Errorf("sluice did not come up: %w", ctx.Err())
		case <-time.After(20 * time.Millisecond):
		}
	}
}

// checkRelease refuses a sluice that is too old. One that is no release says nothing of itself, and
// knew all that it was started with.
func (g *Gateway) checkRelease(version string) error {
	if !semver.IsValid(version) {
		g.config.Log.Warn("which release of sluice this is, is not known", "program", g.config.Program, "says", version)
		return nil
	}
	if semver.Compare(version, oldest) < 0 {
		return fmt.Errorf("%s is sluice %s, which is too old: the launcher needs %s or later", g.config.Program, version, oldest)
	}
	return nil
}

func (g *Gateway) log() string { return filepath.Join(g.config.Folder, "log") }

// said is what is in the log from a place on.
func (g *Gateway) said(from int64) string {
	content, err := os.ReadFile(g.log())
	if err != nil {
		return err.Error()
	}
	return strings.ToValidUTF8(string(bytes.TrimSpace(content[min(from, int64(len(content))):])), "?")
}

func firstLine(s string) string {
	line, _, _ := strings.Cut(s, "\n")
	return line
}

func lastLine(s string) string { return s[strings.LastIndexByte(s, '\n')+1:] }

// end ends the sluice that runs, also one of the launcher before this one. The caller holds mu.
func (g *Gateway) end(ctx context.Context) error {
	g.instance, g.process, g.doors = "", nil, nil
	if err := endListener(ctx, filepath.Join(g.config.Folder, "control.sock"), endWithin); err != nil {
		return fmt.Errorf("end sluice: %w", err)
	}
	return g.dropFolders(nil)
}

// look starts sluice again when it ended or hangs, and gives it its table when it has none. The first
// start is at once, and each one after it waits longer until one stays.
func (g *Gateway) look(ctx context.Context) {
	ticks := time.NewTicker(g.config.Every)
	defer ticks.Stop()
	pause := g.config.Every
	for {
		var ended chan struct{}
		g.mu.Lock()
		if g.process != nil {
			ended = g.process.ended
		}
		g.mu.Unlock()
		select {
		case <-ctx.Done():
			return
		case <-ended:
		case <-ticks.C:
		}
		mended, err := g.mend(ctx)
		if err != nil && ctx.Err() == nil {
			g.config.Log.Error("the boxes have no way to the network", "error", err, "next try in", pause)
		}
		if err == nil && !mended {
			pause = g.config.Every
			continue
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(pause):
		}
		pause = min(2*pause, maxPause)
	}
}

// mend reports whether there was something to do.
func (g *Gateway) mend(ctx context.Context) (bool, error) {
	ctx, cancel := context.WithTimeout(ctx, changeWithin)
	defer cancel()
	g.mu.Lock()
	defer g.mu.Unlock()
	why, gone := "it does not answer", false
	// takeEnd forgets the sluice that this launcher started, once it has ended, and keeps how.
	takeEnd := func() {
		if g.process == nil {
			return
		}
		select {
		case <-g.process.ended:
			why = fmt.Sprintf("it ended (%v), and its log with: %s", g.process.how, lastLine(g.said(0)))
			g.instance, g.process, gone = "", nil, true
		default:
		}
	}
	takeEnd()
	if len(g.doors) == 0 {
		if gone {
			g.config.Log.Warn("sluice is not there any more, and no box needs it", "why", why)
		}
		return false, nil
	}
	health, err := g.health(ctx)
	if err == nil && health.Instance == g.instance && health.Table {
		return false, nil
	}
	if ctx.Err() != nil {
		return false, ctx.Err()
	}
	if err != nil || health.Instance != g.instance {
		// Its sockets close before it has been waited for, and a new one in its place would lose how it ended.
		if g.process != nil {
			select {
			case <-g.process.ended:
				takeEnd()
			case <-time.After(seenEndedWithin):
			}
		}
		g.config.Log.Warn("sluice is started again", "why", why)
		if err := g.start(ctx); err != nil {
			return true, err
		}
	}
	return true, g.set(ctx, g.doors)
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
