use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const IMAGE: &str = concat!("ghcr.io/codeh007/mtm-gh-runner:", env!("CARGO_PKG_VERSION"));
const DIND: &str =
    "docker:29.3.0-dind@sha256:1ba18449911d01f477a3fc104123c85d677addc60701b14b3fcb5381f9c4a537";
const DIND_SOCKET: &str = "--host=unix:///var/run/docker.sock";
const PREFIX: &str = "mtm-gh-runner";
const CPU_SHARES: &str = "512";
const LOCK: &str = "/tmp/mtm-gh-runner.lock";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CpuPolicy {
    Shared,
    Partition,
}

impl CpuPolicy {
    fn parse(value: Option<&str>) -> Result<Self> {
        match value.unwrap_or("shared") {
            "shared" => Ok(Self::Shared),
            "partition" => Ok(Self::Partition),
            value => Err(format!(
                "MTM_GH_RUNNER_CPU_POLICY={value}: want shared or partition"
            )),
        }
    }
}

fn cpu_policy() -> Result<CpuPolicy> {
    match std::env::var("MTM_GH_RUNNER_CPU_POLICY") {
        Ok(value) => CpuPolicy::parse(Some(&value)),
        Err(std::env::VarError::NotPresent) => CpuPolicy::parse(None),
        Err(std::env::VarError::NotUnicode(_)) => CpuPolicy::parse(Some("<non-Unicode value>")),
    }
}

fn parse_cpu_list(value: &str) -> Result<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in value.split(',') {
        let invalid = || format!("invalid allowed CPU list: {value}");
        if let Some((first, last)) = part.split_once('-') {
            let first = first.parse::<usize>().map_err(|_| invalid())?;
            let last = last.parse::<usize>().map_err(|_| invalid())?;
            if first > last {
                return Err(invalid());
            }
            cpus.extend(first..=last);
        } else {
            cpus.push(part.parse::<usize>().map_err(|_| invalid())?);
        }
    }
    cpus.sort_unstable();
    if cpus.is_empty() || cpus.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(format!("invalid allowed CPU list: {value}"));
    }
    Ok(cpus)
}

fn partition_cpu_sets(allowed: &[usize], slots: usize) -> Result<Vec<String>> {
    if slots == 0 || allowed.len() < slots {
        return Err(format!(
            "CPU policy partition needs at least one allowed CPU per runner slot ({} CPU(s), {slots} slot(s))",
            allowed.len()
        ));
    }
    let base = allowed.len() / slots;
    let extra = allowed.len() % slots;
    let mut start = 0;
    Ok((0..slots)
        .map(|slot| {
            let count = base + usize::from(slot < extra);
            let cpus = allowed[start..start + count]
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",");
            start += count;
            cpus
        })
        .collect())
}

fn slot_cpu_sets(policy: CpuPolicy, slots: usize) -> Result<Vec<Option<String>>> {
    match policy {
        CpuPolicy::Shared => Ok(vec![None; slots]),
        CpuPolicy::Partition => {
            let status = std::fs::read_to_string("/proc/self/status")
                .map_err(|error| format!("/proc/self/status: {error}"))?;
            let allowed = status
                .lines()
                .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
                .ok_or_else(|| "Cpus_allowed_list is missing from /proc/self/status".to_string())?;
            parse_cpu_list(allowed.trim())
                .and_then(|cpus| partition_cpu_sets(&cpus, slots))
                .map(|sets| sets.into_iter().map(Some).collect())
        }
    }
}

static STOPPING: AtomicBool = AtomicBool::new(false);

type Result<T> = std::result::Result<T, String>;

struct RunnerConfig {
    repository: String,
    labels: Vec<String>,
    runner_group_id: u64,
}

impl RunnerConfig {
    fn from_env() -> Result<Self> {
        let repository = std::env::var("MTM_GH_RUNNER_REPOSITORY")
            .map_err(|_| "MTM_GH_RUNNER_REPOSITORY is required")?;
        let labels = std::env::var("MTM_GH_RUNNER_LABELS")
            .map_err(|_| "MTM_GH_RUNNER_LABELS is required")?;
        let runner_group_id = std::env::var("MTM_GH_RUNNER_GROUP_ID")
            .map_err(|_| "MTM_GH_RUNNER_GROUP_ID is required")?;
        Self::parse(&repository, &labels, &runner_group_id)
    }

    fn parse(repository: &str, labels: &str, runner_group_id: &str) -> Result<Self> {
        let mut parts = repository.split('/');
        let owner = parts.next().unwrap_or_default();
        let name = parts.next().unwrap_or_default();
        if owner.is_empty() || name.is_empty() || parts.next().is_some() {
            return Err(format!(
                "MTM_GH_RUNNER_REPOSITORY={repository}: want owner/repo"
            ));
        }
        let valid_owner = owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        let valid_name = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if !valid_owner || !valid_name || name == "." || name == ".." {
            return Err(format!(
                "MTM_GH_RUNNER_REPOSITORY={repository}: want owner/repo"
            ));
        }

        let labels = labels
            .split(',')
            .map(str::trim)
            .map(str::to_string)
            .collect::<Vec<_>>();
        if labels.is_empty() || labels.iter().any(String::is_empty) {
            return Err(
                "MTM_GH_RUNNER_LABELS must contain non-empty comma-separated labels".into(),
            );
        }

        let runner_group_id = runner_group_id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or(format!(
                "MTM_GH_RUNNER_GROUP_ID={runner_group_id}: want a positive integer"
            ))?;

        Ok(Self {
            repository: repository.to_string(),
            labels,
            runner_group_id,
        })
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("mtm-gh-runner {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args != ["run"] {
        eprintln!("usage: mtm-gh-runner run");
        std::process::exit(2);
    }
    if let Err(error) = run() {
        eprintln!("mtm-gh-runner: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    if let Err(error) = dotenvy::dotenv()
        && !error.not_found()
    {
        return Err(format!(".env: {error}"));
    }
    let config = RunnerConfig::from_env()?;
    let slots = concurrency()?;
    let cpu_policy = cpu_policy()?;
    let slot_cpus = slot_cpu_sets(cpu_policy, slots)?;
    let host = hostname()?;
    let lock = File::create(LOCK).map_err(|error| format!("{LOCK}: {error}"))?;
    lock.try_lock()
        .map_err(|_| {
            format!(
                "another instance is running (holds {LOCK}); stop it with `pkill -INT -f 'release/mtm-gh-runner run'`, then start again"
            )
        })?;
    ctrlc::set_handler(move || {
        STOPPING.store(true, Ordering::SeqCst);
        for slot in 0..slots {
            let _ = quiet("docker", &["kill", "--signal", "INT", &runner(slot)]);
        }
    })
    .map_err(|error| error.to_string())?;
    let leftovers = capture(
        "docker",
        [
            "ps",
            "--all",
            "--quiet",
            "--filter",
            &format!("name=^{PREFIX}"),
        ],
    )?;
    if !leftovers.is_empty() {
        capture(
            "docker",
            ["rm", "--force", "--volumes"]
                .into_iter()
                .chain(leftovers.lines()),
        )?;
    }
    eprintln!("mtm-gh-runner: {slots} slot(s), CPU policy {cpu_policy:?}");
    scope(|threads| {
        for (slot, cpus) in slot_cpus.iter().enumerate() {
            let host = &host;
            let config = &config;
            let cpus = cpus.as_deref();
            eprintln!("mtm-gh-runner[{slot}]: CPUs {}", cpus.unwrap_or("shared"));
            threads.spawn(move || serve(host, config, slot, cpus));
        }
    });
    Ok(())
}

fn concurrency() -> Result<usize> {
    if let Ok(value) = std::env::var("MTM_GH_RUNNER_CONCURRENCY") {
        return value.parse().ok().filter(|&slots| slots > 0).ok_or(format!(
            "MTM_GH_RUNNER_CONCURRENCY={value}: want a positive integer"
        ));
    }
    let cpus = std::thread::available_parallelism().map_or(1, |cpus| cpus.get());
    let memory_gib = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|meminfo| {
            meminfo
                .lines()
                .find_map(|line| line.strip_prefix("MemTotal:"))?
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<usize>()
                .ok()
        })
        .map_or(0, |kib| kib >> 20);
    Ok((cpus / 2).min(memory_gib / 8).max(1))
}

fn serve(host: &str, config: &RunnerConfig, slot: usize, cpus: Option<&str>) {
    while !STOPPING.load(Ordering::SeqCst) {
        if let Err(error) = iteration(host, config, slot, cpus) {
            eprintln!("mtm-gh-runner[{slot}]: {error}; retrying in 30s");
            for _ in 0..30 {
                if STOPPING.load(Ordering::SeqCst) {
                    break;
                }
                sleep(Duration::from_secs(1));
            }
        }
    }
}

fn iteration(host: &str, config: &RunnerConfig, slot: usize, cpus: Option<&str>) -> Result<()> {
    let (id, jit) = jit_config(config, &format!("{host}-{slot}-{}", unix_seconds()))?;
    let session = session(slot, &jit, cpus);
    let _ = quiet(
        "gh",
        &[
            "api",
            "--method",
            "DELETE",
            &format!("repos/{}/actions/runners/{id}", config.repository),
        ],
    );
    let removed = capture(
        "docker",
        ["rm", "--force", "--volumes", &runner(slot), &dind(slot)],
    );
    session.and(removed).map(drop)
}

fn runner(slot: usize) -> String {
    format!("{PREFIX}-{slot}")
}

fn dind(slot: usize) -> String {
    format!("{PREFIX}-{slot}-dind")
}

fn jit_config(config: &RunnerConfig, name: &str) -> Result<(String, String)> {
    let mut request = vec![
        "api".to_string(),
        "--method".to_string(),
        "POST".to_string(),
        format!(
            "repos/{}/actions/runners/generate-jitconfig",
            config.repository
        ),
        "-f".to_string(),
        format!("name={name}"),
        "-F".to_string(),
        format!("runner_group_id={}", config.runner_group_id),
        "--jq".to_string(),
        ".runner.id, .encoded_jit_config".to_string(),
    ];
    request.extend(
        config
            .labels
            .iter()
            .flat_map(|label| ["-f".to_string(), format!("labels[]={label}")]),
    );
    let output = capture("gh", request)?;
    let (id, jit) = output
        .split_once('\n')
        .ok_or("unexpected generate-jitconfig response")?;
    Ok((id.to_string(), jit.to_string()))
}

fn session(slot: usize, jit: &str, cpus: Option<&str>) -> Result<()> {
    let dind = dind(slot);
    let docker_volume = format!("{PREFIX}-docker-{slot}:/var/lib/docker");
    let mut dind_args = vec![
        "run",
        "--detach",
        "--privileged",
        "--name",
        &dind,
        "--memory",
        "2g",
        "--cpu-shares",
        CPU_SHARES,
    ];
    if let Some(cpus) = cpus {
        dind_args.extend(["--cpuset-cpus", cpus]);
    }
    dind_args.extend([
        "--volume",
        &docker_volume,
        DIND,
        "dockerd",
        DIND_SOCKET,
        "--host=tcp://127.0.0.1:2375",
        "--tls=false",
    ]);
    capture("docker", dind_args)?;
    let ready = (0..60).any(|_| {
        let up = quiet("docker", &["exec", &dind, "docker", DIND_SOCKET, "info"]);
        if !up {
            sleep(Duration::from_secs(1));
        }
        up
    });
    if !ready {
        return Err("dind did not become ready".into());
    }
    let daemon = ["exec", &dind, "docker", DIND_SOCKET];
    let cleanup: [(&[&str], &[&str]); 3] = [
        (&["ps", "--all", "--quiet"], &["rm", "--force", "--volumes"]),
        (&["volume", "ls", "--quiet"], &["volume", "rm"]),
        (
            &["network", "ls", "--quiet", "--filter=type=custom"],
            &["network", "rm"],
        ),
    ];
    for (list, remove) in cleanup {
        let leftovers = capture("docker", daemon.into_iter().chain(list.iter().copied()))?;
        if !leftovers.is_empty() {
            capture(
                "docker",
                daemon
                    .into_iter()
                    .chain(remove.iter().copied())
                    .chain(["--"])
                    .chain(leftovers.lines()),
            )?;
        }
    }
    if STOPPING.load(Ordering::SeqCst) {
        return Ok(());
    }
    let runner_name = runner(slot);
    let network = format!("container:{dind}");
    let cache_volume = format!("{PREFIX}-cache-{slot}:/opt/cache");
    let mut runner_args = vec![
        "run",
        "--name",
        &runner_name,
        "--network",
        &network,
        "--volume",
        &cache_volume,
        "--memory",
        "6g",
        "--cpu-shares",
        CPU_SHARES,
    ];
    if let Some(cpus) = cpus {
        runner_args.extend(["--cpuset-cpus", cpus]);
    }
    runner_args.extend([
        "--env",
        "DOCKER_HOST=tcp://127.0.0.1:2375",
        "--env",
        "ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=0",
        "--env",
        "ACTIONS_RUNNER_INPUT_JITCONFIG",
        IMAGE,
        "/home/runner/run.sh",
    ]);
    let status = Command::new("docker")
        .args(&runner_args)
        .env("ACTIONS_RUNNER_INPUT_JITCONFIG", jit)
        .process_group(0)
        .status()
        .map_err(|error| format!("docker: {error}"))?;
    if status.success() || STOPPING.load(Ordering::SeqCst) {
        Ok(())
    } else {
        Err(format!("runner exited with {status}"))
    }
}

fn quiet(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn capture<I, S>(program: &str, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !output.status.success() {
        return Err(format!("{program} exited with {}", output.status));
    }
    String::from_utf8(output.stdout)
        .map(|stdout| stdout.trim().to_string())
        .map_err(|error| error.to_string())
}

fn hostname() -> Result<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_string())
        .map_err(|error| format!("hostname: {error}"))
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{CpuPolicy, RunnerConfig, parse_cpu_list, partition_cpu_sets, slot_cpu_sets};

    #[test]
    fn parses_repository_labels_and_group() {
        let config = RunnerConfig::parse("owner/repo", "self-hosted, linux, x64", "7").unwrap();

        assert_eq!(config.repository, "owner/repo");
        assert_eq!(config.labels, ["self-hosted", "linux", "x64"]);
        assert_eq!(config.runner_group_id, 7);
    }

    #[test]
    fn rejects_invalid_repository() {
        assert!(RunnerConfig::parse("owner", "linux", "1").is_err());
        assert!(RunnerConfig::parse("owner/repo/extra", "linux", "1").is_err());
        assert!(RunnerConfig::parse("owner/repo?target=other", "linux", "1").is_err());
    }

    #[test]
    fn rejects_empty_labels_and_invalid_group() {
        assert!(RunnerConfig::parse("owner/repo", "linux,,x64", "1").is_err());
        assert!(RunnerConfig::parse("owner/repo", "linux", "0").is_err());
    }

    #[test]
    fn defaults_to_shared_cpu_policy_and_accepts_partition() {
        assert_eq!(CpuPolicy::parse(None).unwrap(), CpuPolicy::Shared);
        assert_eq!(
            CpuPolicy::parse(Some("partition")).unwrap(),
            CpuPolicy::Partition
        );
        assert!(CpuPolicy::parse(Some("unlimited")).is_err());
        assert_eq!(
            slot_cpu_sets(CpuPolicy::Shared, 3).unwrap(),
            vec![None, None, None]
        );
    }

    #[test]
    fn parses_allowed_cpu_ranges_and_rejects_invalid_lists() {
        assert_eq!(parse_cpu_list("2-4,8,10-11").unwrap(), [2, 3, 4, 8, 10, 11]);
        for invalid in ["", "2,,4", "5-3", "2-4,4"] {
            assert!(
                parse_cpu_list(invalid).is_err(),
                "unexpectedly accepted {invalid}"
            );
        }
    }

    #[test]
    fn partitions_allowed_cpus_evenly_for_dynamic_slot_counts() {
        assert_eq!(
            partition_cpu_sets(&(0..16).collect::<Vec<_>>(), 4).unwrap(),
            vec!["0,1,2,3", "4,5,6,7", "8,9,10,11", "12,13,14,15"]
        );
        assert_eq!(
            partition_cpu_sets(&[2, 4, 6, 8, 10], 3).unwrap(),
            vec!["2,4", "6,8", "10"]
        );
    }

    #[test]
    fn rejects_more_runner_slots_than_allowed_cpus() {
        assert!(partition_cpu_sets(&[0, 2, 4], 4).is_err());
        assert!(partition_cpu_sets(&[0, 2, 4], 0).is_err());
    }
}
