//go:build linux && guide

// Package guide_test follows docs/guide as a person does: each command as it stands there, one after another,
// in two terminals, with the packages that `make package` built. It installs Adam on the machine and changes
// what AppArmor allows there, so it is for a runner that is thrown away.
//
// Three things are not what a person has. The address of the downloads and the source of the release lead to
// what was built here, and the model is a fake.
package guide_test

import (
	"bufio"
	"context"
	"fmt"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"go.yaml.in/yaml/v3"

	"github.com/garamsh/adam/tests/reach"
)

const (
	repository = "../.."
	debian     = "Ubuntu 24.04 or Debian 13"
	fedora     = "Fedora 44"
	arch       = "Arch"
	archive    = "Without a package"
	model      = "With a model"
	away       = "Take it all away"
	tried      = "~/try-adam"
	madeUpKey  = "made-up-model-key"
)

func TestMain(m *testing.M) {
	code := m.Run()
	if err := reach.Remove(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		code = 1
	}
	os.Exit(code)
}

func TestGuide_ThePackageRunsABodyAModelAndThePluginOfThePerson(t *testing.T) {
	limit(t, true)
	p := newPerson(t)
	run, plugin := stepsOf(t, "run.md"), stepsOf(t, "plugin.md")

	p.follow(without(t, run, fedora, arch, archive, model, away))
	assert.Equal(t, "hello\n", p.read("~/work/demo/hello.txt"))
	p.startAgain("adam run first-bot.yaml", "first")

	p.follow(only(t, run, model))
	assert.Equal(t, os.FileMode(0o600), p.info("~/try-adam/model.key").Mode().Perm())

	p.follow(plugin)
	assert.Regexp(t, `^[1-6]\n$`, p.read("~/work/dice/rolls.txt"))
	p.giveTheDiceToTheModel()
	assert.Regexp(t, `^[1-6]\n[1-6]\n$`, p.read("~/work/dice/rolls.txt"))

	remove := p.says("run.md", "sudo apt-get remove adam")
	p.here().does(remove + " --yes")
	p.follow(only(t, run, away))
	for _, left := range []string{"/usr/bin/adam", "/usr/libexec/adam", "/etc/apparmor.d/adam-bwrap", p.at(tried), p.at("~/.local/state/adam")} {
		assert.NoFileExists(t, left)
		assert.NoDirExists(t, left)
	}
	assert.Equal(t, "hello\n", p.read("~/work/demo/hello.txt"), "what the agent made")
}

func TestGuide_TheArchiveRunsABodyWhereAppArmorLetsIt(t *testing.T) {
	limit(t, false)
	p := newPerson(t)
	run := stepsOf(t, "run.md")

	p.follow(without(t, run, debian, fedora, arch, model, away))
	assert.Equal(t, "hello\n", p.read("~/work/demo/hello.txt"))

	// Ubuntu as it comes. The guide sends its people to the .deb and quotes this.
	limit(t, true)
	quoted, _, _ := strings.Cut(p.says("run.md", "this machine lets /usr/bin/bwrap make no box: …"), "…")
	p.here().typed("adam run first-bot.yaml")
	p.here().shows(quoted)
	p.end("first")

	p.follow(only(t, run, away))
	assert.NoDirExists(t, p.at(tried))
}

// The other systems have no runner. That their package is there under the name that the guide makes is seen here,
// and `make package-check` installs it.
func TestGuide_EachPackageOfTheGuideIsThere(t *testing.T) {
	run := stepsOf(t, "run.md")
	names := only(t, run, "Get the programs")[0].lines[0]
	for _, system := range []string{debian, fedora, arch, archive} {
		naming := only(t, run, system)[0].lines[0]
		require.True(t, strings.HasPrefix(naming, "package="), naming)
		name, err := exec.Command("bash", "-c", ofThisBuild(names)+"\n"+naming+"\necho \"$package\"").Output()
		require.NoError(t, err)
		assert.FileExists(t, filepath.Join(packages(), strings.TrimSpace(string(name))), system)
	}
}

// packages is the folder that `make package` filled.
func packages() string { return filepath.Join(repository, "target", "package", "out") }

// version is the tag that the packages were built for.
func version() string { return os.Getenv("ADAM_GUIDE_VERSION") }

var release = regexp.MustCompile(`^tag=\S+ version=\S+ arch=\S+$`)

// ofThisBuild is the first line of the guide, changed as the guide says, to the tag of the packages.
func ofThisBuild(line string) string {
	if !release.MatchString(line) {
		return line
	}
	return fmt.Sprintf("tag=%s version=%s arch=%s", version(),
		strings.Replace(strings.TrimPrefix(version(), "v"), "-", "~", 1), runtime.GOARCH)
}

// limit sets whether AppArmor keeps programs that it does not know from making a box, as Ubuntu has it.
func limit(t *testing.T, on bool) {
	t.Helper()
	value := "0"
	if on {
		value = "1"
	}
	output, err := exec.Command("sudo", "sysctl", "--write", "kernel.apparmor_restrict_unprivileged_userns="+value).CombinedOutput()
	require.NoError(t, err, "%s", output)
}

// person is who follows the guides, with a home folder of their own and up to two terminals.
type person struct {
	t           *testing.T
	home        string
	environment []string
	terminals   []*terminal
	// path is the line that a new terminal needs, where Adam came without a package.
	path string
	// running is the body that `adam run` runs in the first terminal.
	running string
}

func newPerson(t *testing.T) *person {
	t.Helper()
	// Short, for the paths of the sockets.
	home, err := os.MkdirTemp("", "home-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(home)) })
	p := &person{t: t, home: home}
	p.write("~/.curlrc", publish(t, home), 0o600)
	p.environment = []string{"HOME=" + home, "TERM=dumb", "LANG=C.UTF-8", "GOPROXY=" + source(t) + ",https://proxy.golang.org", "GONOSUMDB=github.com/garamsh/adam"}
	for _, name := range []string{"PATH", "USER", "LOGNAME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"} {
		p.environment = append(p.environment, name+"="+os.Getenv(name))
	}
	// What was loaded already is not loaded again.
	for _, name := range []string{"GOMODCACHE", "GOCACHE"} {
		value, err := exec.Command("go", "env", name).Output()
		require.NoError(t, err)
		p.environment = append(p.environment, name+"="+strings.TrimSpace(string(value)))
	}
	return p
}

// at is the path of a file that the guides name with `~`.
func (p *person) at(path string) string {
	return filepath.Join(p.home, strings.TrimPrefix(path, "~"))
}

func (p *person) read(path string) string {
	p.t.Helper()
	content, err := os.ReadFile(p.at(path))
	require.NoError(p.t, err)
	return string(content)
}

func (p *person) write(path, content string, mode os.FileMode) {
	p.t.Helper()
	require.NoError(p.t, os.MkdirAll(filepath.Dir(p.at(path)), 0o700))
	require.NoError(p.t, os.WriteFile(p.at(path), []byte(content), mode))
}

func (p *person) info(path string) os.FileInfo {
	p.t.Helper()
	info, err := os.Stat(p.at(path))
	require.NoError(p.t, err)
	return info
}

// says returns a command or an answer that the guide has in its prose, so that the test uses no other words.
func (p *person) says(guide, words string) string {
	p.t.Helper()
	text, err := os.ReadFile(filepath.Join(repository, "docs", "guide", guide))
	require.NoError(p.t, err)
	require.Contains(p.t, string(text), "`"+words+"`")
	return words
}

func (p *person) terminal(number int, name string) *terminal {
	p.t.Helper()
	for len(p.terminals) <= number {
		opened := openTerminal(p.t, name, p.home, p.environment)
		if p.path != "" {
			opened.does(p.path)
		}
		p.terminals = append(p.terminals, opened)
	}
	return p.terminals[number]
}

func (p *person) here() *terminal { return p.terminal(0, "first") }

func (p *person) other() *terminal {
	p.here()
	return p.terminal(1, "other")
}

// follow does the steps in their order.
func (p *person) follow(steps []step) {
	p.t.Helper()
	for _, s := range steps {
		for _, file := range s.files {
			content, err := os.ReadFile(file)
			require.NoError(p.t, err)
			p.write(filepath.Join(s.folder, filepath.Base(file)), string(content), 0o600)
		}
		for _, line := range s.lines {
			switch {
			case strings.HasPrefix(line, "adam run "):
				p.start(line)
			case strings.HasPrefix(line, "adam events "):
				p.watch(line)
			case strings.HasPrefix(line, "adam stop "):
				p.end(strings.TrimPrefix(line, "adam stop "))
			case s.elsewhere:
				p.other().does(line)
			default:
				if strings.HasPrefix(line, "export PATH=") {
					p.path = line
				}
				p.here().does(ofThisBuild(line))
			}
		}
	}
}

// bodies are what the bodies of the guides have, as `adam status` says it, by the file of the spec.
var bodies = map[string]struct {
	name string
	has  []string
	// ends is the last thing that the guide has the person see in the events.
	ends string
}{
	"first-bot.yaml": {"first", []string{"plugin brain: running", "unit desk: registered"}, "exit 0: hello.txt"},
	"one-bot.yaml":   {"demo", []string{"plugin llm: running", "unit desk: registered"}, "done"},
	"bot.yaml":       {"dice", []string{"plugin brain: running", "unit dice: registered"}, "answer: "},
}

// start starts a body and waits as long as its plugins take, which is less than a person takes to go to
// another terminal and type.
func (p *person) start(line string) {
	p.t.Helper()
	require.Empty(p.t, p.running, "the guide starts a body in the terminal of another")
	file := strings.Fields(line)[2]
	body, known := bodies[file]
	require.True(p.t, known, "the test knows no body of %s", file)
	if file == "one-bot.yaml" {
		p.changeToOwnModel()
	}
	p.here().typed(line)
	p.here().shows("runs with revision")
	p.running = body.name
	p.other().wait("the plugins of "+body.name, func() bool {
		p.other().typed("adam status " + body.name)
		p.other().ended("adam status")
		return !slices.ContainsFunc(body.has, func(has string) bool { return !strings.Contains(p.other().since(), has) })
	})
}

// watch looks at the events until they end as the guide says, and leaves them with Ctrl-C.
func (p *person) watch(line string) {
	p.t.Helper()
	p.other().typed(line)
	for _, body := range bodies {
		if body.name == p.running {
			p.other().shows(body.ends)
		}
	}
	p.other().press("\x03")
	p.other().ended(line)
}

// end ends the body, and `adam run` in the first terminal with it.
func (p *person) end(body string) {
	p.t.Helper()
	p.other().does("adam stop " + body)
	require.Equal(p.t, "0", p.here().ended("adam run"), "the exit status of adam run")
	p.running = ""
}

// startAgain sees that a body goes on where it was: its file is there and the events that were seen are not
// shown again.
func (p *person) startAgain(line, body string) {
	p.t.Helper()
	p.start(line)
	p.other().does(fmt.Sprintf("adam say %s 'say again'", body))
	p.other().typed("adam events " + body)
	p.other().shows("again")
	assert.NotContains(p.t, p.other().since(), "exit 0: hello.txt")
	p.other().press("\x03")
	p.other().ended("adam events")
	p.end(body)
}

// changeToOwnModel does the numbered list of "With a model": the key, the model's address and no tool server.
// The model is a fake that is served over TLS with this machine's trust. It is in a private network, which a
// spec has to say and a provider's address does not need.
func (p *person) changeToOwnModel() {
	p.t.Helper()
	if strings.Contains(p.read("~/try-adam/one-bot.yaml"), "base_url") {
		return
	}
	p.write("~/try-adam/model.key", madeUpKey+"\n", 0o600)
	address := reach.Open(p.t, p.fakeModel())
	p.changeSpec("~/try-adam/one-bot.yaml", func(spec map[string]any) {
		plugins, routes := spec["plugins"].([]any), spec["routes"].([]any)
		spec["plugins"] = slices.DeleteFunc(plugins, func(plugin any) bool { return plugin.(map[string]any)["name"] == "web" })
		spec["routes"] = slices.DeleteFunc(routes, func(route any) bool { return route.(map[string]any)["connection"] == "web" })
		for _, plugin := range spec["plugins"].([]any) {
			if llm := plugin.(map[string]any); llm["name"] == "llm" {
				llm["box"] = map[string]any{"hosts": []any{address}, "private_hosts": []any{address}}
				llm["settings"] = map[string]any{"base_url": "https://" + address}
			}
		}
	})
}

func (p *person) changeSpec(path string, change func(spec map[string]any)) {
	p.t.Helper()
	spec := map[string]any{}
	require.NoError(p.t, yaml.Unmarshal([]byte(p.read(path)), &spec))
	change(spec)
	content, err := yaml.Marshal(spec)
	require.NoError(p.t, err)
	p.write(path, string(content), 0o600)
}

// fakeModel starts the fake of the archive that the guide has the person download.
func (p *person) fakeModel() http.Handler {
	p.t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	command := exec.CommandContext(ctx, p.at("~/try-adam/conformance/adam-conformance"), "fake", "model", "--model-key", madeUpKey)
	output, err := command.StdoutPipe()
	require.NoError(p.t, err)
	require.NoError(p.t, command.Start())
	p.t.Cleanup(func() {
		cancel()
		_ = command.Wait()
	})
	address, err := bufio.NewReader(output).ReadString('\n')
	require.NoError(p.t, err)
	return httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: strings.TrimSpace(address)})
}

// giveTheDiceToTheModel does what the guide of the plugin says at the end of "Attach it": the same entry and
// the same route in the spec of the agent with a model, which then rolls.
func (p *person) giveTheDiceToTheModel() {
	p.t.Helper()
	dice := map[string]any{}
	require.NoError(p.t, yaml.Unmarshal([]byte(p.read("~/try-adam/dice/bot.yaml")), &dice))
	p.changeSpec("~/try-adam/one-bot.yaml", func(spec map[string]any) {
		for _, plugin := range dice["plugins"].([]any) {
			if entry := plugin.(map[string]any); entry["name"] == "dice" {
				entry["program"] = map[string]any{"path": "./dice/dice"}
				spec["plugins"] = append(spec["plugins"].([]any), entry)
			}
		}
		spec["routes"] = append(spec["routes"].([]any), map[string]any{"connection": "dice", "brain": "llm"})
	})
	p.here().does("cd " + tried)
	p.start("adam run one-bot.yaml --key model=model.key")
	p.other().does(`adam say demo 'call dice__roll {"sides":6}'`)
	p.watch("adam events demo")
	p.end("demo")
}
