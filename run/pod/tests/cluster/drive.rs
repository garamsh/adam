//! What is done to the cluster: the Pod of `packaging/deploy/pod.yaml`, with a second plugin
//! container and with the programs of this build in place of those of the image.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

/// Moved by: the PM, by hand.
const SHELL_IMAGE: &str =
    "busybox@sha256:ab3c17bffe320906cb217e1ef8d840a2c188a4a133b53216f6f10acb6360981d"; // 1.37-musl
pub const PROGRAM: &str = "/run/adam/bin/program";
const LAUNCHER: &str = "/run/adam/bin/adam-launcher";
const WRAPPER: &str = "/run/adam/bin/adam-wrapper";
/// The abstract socket of the plugin eyes, in the network that the Pod's containers share.
pub const NEIGHBOUR: &str = "adam-wrapper-neighbour";
/// Where the node has the folder of each test's gateway.
const GATEWAYS: &str = "/run/adam-wrapper-rust-test";
/// What the node's runtime or the Pod may have closed without the wrapper.
const CLOSED_BEFORE: &[&str] = &[
    "a pair of IPv4",
    "io_uring",
    "clone into a namespace",
    "clone3",
    "unshare",
    "setns",
    "writing in a folder to read",
];

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("the test needs a cluster: {name} is not set"))
}

fn kubectl(input: &[u8], arguments: &[&str]) -> Result<String, String> {
    let mut child = Command::new("kubectl")
        .args(["--context", &variable("ADAM_TEST_CONTEXT")])
        .args(["--namespace", &variable("ADAM_TEST_NAMESPACE")])
        .arg("--request-timeout=60s")
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("kubectl");
    let mut to = child.stdin.take().expect("its input");
    to.write_all(input).expect("write to kubectl");
    drop(to);
    let done = child.wait_with_output().expect("kubectl");
    let mut said = String::from_utf8_lossy(&done.stdout).into_owned();
    if done.status.success() {
        return Ok(said);
    }
    said.push_str(&String::from_utf8_lossy(&done.stderr));
    Err(said)
}

fn must(input: &[u8], arguments: &[&str]) -> String {
    kubectl(input, arguments).unwrap_or_else(|said| panic!("kubectl {arguments:?}: {said}"))
}

/// A Pod that is deleted when the test ends.
struct Made(String);

impl Made {
    fn new(pod: &Value) -> Self {
        let name = pod["metadata"]["name"].as_str().expect("a name").to_owned();
        let made = Self(name);
        must(pod.to_string().as_bytes(), &["create", "--filename", "-"]);
        made
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let delete = [
            "delete",
            "pod",
            &self.0,
            "--ignore-not-found",
            "--grace-period=5",
            "--timeout=60s",
        ];
        if let Err(said) = kubectl(&[], &delete) {
            eprintln!("the Pod {} is left: {said}", self.0);
        }
    }
}

/// A Pod that does what the node's side does for the Pod `name`: it makes the folder of its
/// gateway, for the group of its containers, and removes it when it ends.
fn nodes_side(name: &str) -> Value {
    let folder = format!("/gateways/{name}");
    let script = format!(
        "trap 'rm -r {folder}; exit' TERM; mkdir {folder}.new && chown 0:65532 {folder}.new && \
         chmod 0770 {folder}.new && mv {folder}.new {folder} || exit; \
         while :; do sleep 1 & wait $!; done"
    );
    json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": format!("{name}-node")},
        "spec": {
            "activeDeadlineSeconds": 600,
            "automountServiceAccountToken": false,
            "containers": [{
                "name": "node", "image": SHELL_IMAGE,
                "command": ["sh", "-c", script],
                "readinessProbe": {"exec": {"command": ["test", "-d", folder]}, "periodSeconds": 1},
                "volumeMounts": [{"name": "gateways", "mountPath": "/gateways"}],
            }],
            "volumes": [{"name": "gateways",
                "hostPath": {"path": GATEWAYS, "type": "DirectoryOrCreate"}}],
        },
    })
}

fn mount(container: &mut Value, volume: &str, path: &str, read_only: bool) {
    let mounts = &mut container["volumeMounts"];
    if mounts.is_null() {
        *mounts = json!([]);
    }
    mounts
        .as_array_mut()
        .expect("mounts")
        .push(json!({"name": volume, "mountPath": path, "readOnly": read_only}));
}

/// The Pod of the example, with `hands` for its brain and `eyes`, a plugin without key and
/// gateway. All else that the example says of a container stays.
fn test_pod(example: &str, name: &str, node: &str) -> Value {
    let mut pod: Value = serde_json::from_str(&example.replace("brain", "hands")).expect("JSON");
    pod["metadata"] = json!({"name": name});
    let spec = &mut pod["spec"];
    spec["nodeName"] = json!(node);
    // It goes by itself when the test could not delete it.
    spec["activeDeadlineSeconds"] = json!(600);
    let containers = spec["containers"].as_array().expect("containers").clone();
    let named = |name: &str| {
        containers
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("the example has no container {name}"))
            .clone()
    };
    assert_eq!(containers.len(), 3);
    let (mut core, mut launcher, mut hands) = (named("core"), named("launcher"), named("hands"));
    let mut eyes: Value =
        serde_json::from_str(&hands.to_string().replace("hands", "eyes")).expect("JSON");
    eyes["volumeMounts"]
        .as_array_mut()
        .expect("mounts")
        .retain(|m| m["name"] == "eyes-wrapper" || m["name"] == "eyes-tmp");
    // The kernel counts the processes of a user, so no two plugin containers have the same.
    eyes["securityContext"]["runAsUser"] = json!(65531);

    let volumes = spec["volumes"].as_array_mut().expect("volumes");
    for volume in volumes.iter_mut() {
        if volume["name"] == "hands-key" {
            // The core's container fills it. In the example it comes from a secret.
            *volume = json!({"name": "hands-key", "emptyDir": {}});
        } else if volume["name"] == "hands-gateway" {
            volume["hostPath"]["path"] = json!(format!("{GATEWAYS}/{name}"));
        }
    }
    for empty in [
        "bin",
        "eyes-wrapper",
        "eyes-tmp",
        "ca",
        "sockets",
        "work",
        "read",
        "other",
    ] {
        volumes.push(json!({"name": empty, "emptyDir": {}}));
    }
    mount(
        &mut launcher,
        "eyes-wrapper",
        "/run/adam/wrappers/eyes",
        false,
    );
    mount(&mut core, "hands-key", "/files/keys", false);
    mount(&mut core, "hands-gateway", "/files/gateway", false);
    for (volume, path) in [
        ("ca", "/run/adam/ca"),
        ("sockets", "/run/adam/sockets"),
        ("work", crate::probe::WORK),
        ("read", crate::probe::READ),
    ] {
        mount(&mut core, volume, &format!("/files/{volume}"), false);
        mount(&mut hands, volume, path, volume != "work");
    }
    mount(&mut core, "other", "/files/other", false);

    let mut load = json!({
        "name": "load",
        "securityContext": core["securityContext"],
        "resources": core["resources"],
        "command": ["sh", "-c", format!("until test -e {PROGRAM}; do sleep 0.2; done")],
    });
    core["command"] = json!([PROGRAM, "hold"]);
    launcher["command"] = json!([
        LAUNCHER,
        "--dir",
        "/var/lib/adam",
        "--wrappers",
        "/run/adam/wrappers"
    ]);
    let socket = "--socket=/run/adam/launcher/launcher.sock";
    hands["command"] = json!([
        WRAPPER,
        "--plugin=hands",
        socket,
        "--key=model=/run/adam/keys/model",
        "--ca=/run/adam/ca/ca.pem",
        "--gateway=/run/adam/gateway/gateway.sock",
    ]);
    eyes["command"] = json!([WRAPPER, "--plugin=eyes", socket]);
    for container in [&mut core, &mut launcher, &mut hands, &mut eyes, &mut load] {
        container["image"] = json!(SHELL_IMAGE);
        let loads = container["name"] == "load";
        mount(container, "bin", "/run/adam/bin", !loads);
    }
    spec["initContainers"] = json!([load]);
    spec["containers"] = json!([core, launcher, hands, eyes]);
    pod
}

pub fn run() {
    let own = std::env::current_exe().expect("this program");
    let programs = PathBuf::from(variable("ADAM_TEST_PROGRAMS"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example = root.join("packaging/deploy/pod.yaml");
    let example = must(
        &[],
        &[
            "create",
            "--dry-run=client",
            "--output=json",
            "--filename",
            example.to_str().expect("UTF-8"),
        ],
    );
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let name = format!("adam-pod-test-{}", now.expect("a time").as_nanos());

    let node_pod = format!("{name}-node");
    let _node = Made::new(&nodes_side(&name));
    let ready = "--for=condition=Ready";
    must(
        &[],
        &["wait", ready, "--timeout=180s", &format!("pod/{node_pod}")],
    );
    let node = must(
        &[],
        &[
            "get",
            "pod",
            &node_pod,
            "--output",
            "jsonpath={.spec.nodeName}",
        ],
    );
    let _pod = Made::new(&test_pod(&example, &name, &node));
    let until = Instant::now() + Duration::from_secs(180);
    let started = "jsonpath={.status.initContainerStatuses[0].state.running.startedAt}";
    while must(&[], &["get", "pod", &name, "--output", started]).is_empty() {
        assert!(Instant::now() < until, "the Pod does not come up");
        sleep(Duration::from_secs(1));
    }
    // The program last: the others start once it is there.
    for (from, to) in [
        (programs.join("adam-launcher"), LAUNCHER),
        (programs.join("adam-wrapper"), WRAPPER),
        (own, PROGRAM),
    ] {
        let content = fs::read(&from).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
        let script = format!("cat >{to}.new && chmod 0555 {to}.new && mv {to}.new {to}");
        must(
            &content,
            &[
                "exec",
                "--stdin",
                &name,
                "--container",
                "load",
                "--",
                "sh",
                "-c",
                &script,
            ],
        );
    }
    let pod = format!("pod/{name}");
    must(&[], &["wait", ready, "--timeout=60s", &pod]);

    let inside = ["exec", &name, "--container", "core", "--", PROGRAM, "core"];
    match kubectl(&[], &inside) {
        Ok(said) => assert!(said.contains("in the Pod: passed"), "{said}"),
        Err(said) => {
            for container in ["launcher", "hands", "eyes"] {
                let log = kubectl(&[], &["logs", &name, "--container", container]);
                eprintln!("{container}: {}", log.unwrap_or_else(|e| e));
            }
            panic!("in the Pod: {said}");
        }
    }

    // Without the wrapper the same container reaches what the containers of a Pod share.
    let bare = [
        "exec",
        &name,
        "--container",
        "hands",
        "--",
        PROGRAM,
        "probe",
        "reach-bare",
        NEIGHBOUR,
    ];
    // It ends with 7, which kubectl takes for a failure.
    let bare = kubectl(&[], &bare).unwrap_or_else(|said| said);
    // What the wrapper keeps from the plugin is there to be kept.
    for (what, _) in crate::inside::HANDS.iter().filter(|(_, reached)| !reached) {
        assert!(
            CLOSED_BEFORE.contains(what) || bare.lines().any(|l| l == format!("{what}: yes")),
            "without the wrapper, {what}:\n{bare}"
        );
    }
    println!("test the_plugins_of_one_pod_are_kept_apart ... ok");
}
