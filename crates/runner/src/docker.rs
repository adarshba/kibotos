use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use bollard::container::LogOutput;
use bollard::errors::Error as DockerError;
use bollard::models::{ContainerCreateBody, ContainerSummary, HostConfig};
use bollard::query_parameters::{
    CreateImageOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
    RemoveContainerOptionsBuilder, UploadToContainerOptionsBuilder,
};
use bytes::Bytes;
use futures_util::StreamExt;
use kibotos_core::ci::ClaimedJob;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::job::Exit;

const LABEL: &str = "kibotos.runner";
const DEADLINE: &str = "kibotos.deadline";
const PIDS: i64 = 1024;

#[derive(Clone)]
pub struct Docker {
    client: bollard::Docker,
    label: String,
    memory: i64,
    nano_cpus: i64,
}

impl Docker {
    pub fn connect(label: String, memory: i64, cpus: f64) -> Result<Self, DockerError> {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a CPU count times 1e9 fits an i64 by far"
        )]
        let nano_cpus = (cpus * 1e9).round() as i64;
        Ok(Self {
            client: bollard::Docker::connect_with_defaults()?,
            label,
            memory,
            nano_cpus,
        })
    }

    async fn listed(&self) -> Result<Vec<ContainerSummary>, DockerError> {
        let filters = HashMap::from([("label", vec![format!("{LABEL}={}", self.label)])]);
        self.client
            .list_containers(Some(
                ListContainersOptionsBuilder::default()
                    .all(true)
                    .filters(&filters)
                    .build(),
            ))
            .await
    }

    pub async fn sweep(&self) -> Result<usize, DockerError> {
        let now = unix_now();
        let mut swept = 0;
        for container in self.listed().await? {
            if let Some(id) = &container.id
                && expired(container.labels.as_ref(), now)
            {
                self.remove(id).await;
                swept += 1;
            }
        }
        Ok(swept)
    }

    async fn remove(&self, id: &str) {
        let force = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        if let Err(err) = self.client.remove_container(id, Some(force)).await {
            tracing::warn!(%err, container = id, "could not remove a job container");
        }
    }

    async fn pull(&self, image: &str) -> Result<(), DockerError> {
        match self
            .client
            .inspect_image(
                image,
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await
        {
            Ok(_) => return Ok(()),
            Err(DockerError::DockerResponseServerError {
                status_code: 404, ..
            }) => {}
            Err(err) => return Err(err),
        }
        let options = CreateImageOptionsBuilder::default()
            .from_image(image)
            .build();
        let mut progress = self.client.create_image(Some(options), None, None);
        while let Some(step) = progress.next().await {
            step?;
        }
        Ok(())
    }

    fn container(&self, job: &ClaimedJob) -> ContainerCreateBody {
        ContainerCreateBody {
            image: Some(job.image.clone()),
            cmd: Some(vec!["sh".into(), "-c".into(), job.script.clone()]),
            working_dir: Some("/workspace".into()),
            env: Some(
                job.env
                    .iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect(),
            ),
            labels: Some(HashMap::from([
                (LABEL.to_owned(), self.label.clone()),
                (
                    DEADLINE.to_owned(),
                    (unix_now() + u64::try_from(job.timeout_secs).unwrap_or(0)).to_string(),
                ),
            ])),
            tty: Some(false),
            attach_stdin: Some(false),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            network_disabled: Some(false),
            host_config: Some(HostConfig {
                privileged: Some(false),
                security_opt: Some(vec!["no-new-privileges".into()]),
                memory: Some(self.memory),
                memory_swap: Some(self.memory),
                nano_cpus: Some(self.nano_cpus),
                pids_limit: Some(PIDS),
                network_mode: Some("bridge".into()),
                binds: None,
                mounts: None,
                auto_remove: Some(false),
                ..HostConfig::default()
            }),
            ..ContainerCreateBody::default()
        }
    }

    async fn work(
        &self,
        job: &ClaimedJob,
        source: Bytes,
        output: &mpsc::Sender<Vec<u8>>,
        created: &mut Option<String>,
    ) -> Result<i64, DockerError> {
        self.pull(&job.image).await?;
        let id = self
            .client
            .create_container(
                None::<bollard::query_parameters::CreateContainerOptions>,
                self.container(job),
            )
            .await?
            .id;
        *created = Some(id.clone());
        let root = UploadToContainerOptionsBuilder::default().path("/").build();
        self.client
            .upload_to_container(&id, Some(root), bollard::body_full(source))
            .await?;
        self.client.start_container(&id, None).await?;
        let follow = LogsOptionsBuilder::default()
            .follow(true)
            .stdout(true)
            .stderr(true)
            .build();
        let mut logs = self.client.logs(&id, Some(follow));
        while let Some(line) = logs.next().await {
            let message = match line? {
                LogOutput::StdOut { message }
                | LogOutput::StdErr { message }
                | LogOutput::Console { message } => message,
                LogOutput::StdIn { .. } => continue,
            };
            if output.send(message.to_vec()).await.is_err() {
                break;
            }
        }
        let mut waited = self.client.wait_container(&id, None);
        let mut code = None;
        while let Some(done) = waited.next().await {
            match done {
                Ok(response) => code = Some(response.status_code),
                Err(DockerError::DockerContainerWaitError { code: failed, .. }) => {
                    code = Some(failed);
                }
                Err(err) => return Err(err),
            }
        }
        code.ok_or(DockerError::DockerResponseServerError {
            status_code: 500,
            message: "the engine did not report an exit code".into(),
        })
    }

    pub async fn run(
        &self,
        job: &ClaimedJob,
        source: Bytes,
        output: mpsc::Sender<Vec<u8>>,
        stop: CancellationToken,
    ) -> Exit {
        let mut created = None;
        let exit = tokio::select! {
            done = self.work(job, source, &output, &mut created) => match done {
                Ok(code) => Exit::Code(i32::try_from(code).unwrap_or(-1)),
                Err(err) => Exit::Error(err.to_string()),
            },
            () = stop.cancelled() => Exit::Stopped,
        };
        if let Some(id) = created {
            self.remove(&id).await;
        }
        exit
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

// Another runner process with the same token shares the label, and its containers must
// outlive our sweep: a container is a leftover only once the job's own timeout has passed.
fn expired(labels: Option<&HashMap<String, String>>, now: u64) -> bool {
    labels
        .and_then(|labels| labels.get(DEADLINE))
        .and_then(|deadline| deadline.parse::<u64>().ok())
        .is_none_or(|deadline| deadline <= now)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::*;

    fn engine(label: &str) -> Option<Docker> {
        if std::env::var_os("KIBOTOS_TEST_DOCKER").is_none() {
            println!("skipped: set KIBOTOS_TEST_DOCKER=1 to run docker executor tests");
            return None;
        }
        let label = format!("kibotos-test-{label}-{}", std::process::id());
        Some(Docker::connect(label, 256 * 1024 * 1024, 1.0).unwrap())
    }

    fn job(script: &str) -> ClaimedJob {
        ClaimedJob {
            id: 1,
            attempt: 1,
            name: "build".into(),
            image: "alpine:3.22".into(),
            script: kibotos_core::ci::script(&[script.to_owned()]),
            env: BTreeMap::from([("MODE".to_owned(), "release".to_owned())]),
            timeout_secs: 60,
            next_seq: 0,
        }
    }

    fn source() -> Bytes {
        let mut tar = tar::Builder::new(Vec::new());
        let text = b"hello\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "workspace/README.md", &text[..])
            .unwrap();
        Bytes::from(tar.into_inner().unwrap())
    }

    async fn go(docker: &Docker, script: &str, stop: CancellationToken) -> (Exit, String) {
        let (sender, mut receiver) = mpsc::channel(16);
        let job = job(script);
        let exit = docker.run(&job, source(), sender, stop).await;
        let mut text = Vec::new();
        while let Some(chunk) = receiver.recv().await {
            text.extend(chunk);
        }
        (exit, String::from_utf8_lossy(&text).into_owned())
    }

    #[tokio::test]
    async fn docker_runs_the_script_in_workspace_without_the_engine_socket() {
        let Some(docker) = engine("script") else {
            return;
        };
        let (exit, text) = go(
            &docker,
            "pwd; cat README.md; echo $MODE; test ! -e /var/run/docker.sock && echo no-socket; cat /sys/fs/cgroup/memory.max; exit 4",
            CancellationToken::new(),
        )
        .await;
        assert_eq!(exit, Exit::Code(4), "{text}");
        for want in [
            "/workspace\n",
            "hello\n",
            "release\n",
            "no-socket\n",
            "268435456\n",
        ] {
            assert!(text.contains(want), "{want:?} in {text}");
        }
        assert_eq!(
            docker.listed().await.unwrap(),
            [],
            "the container was removed"
        );
    }

    #[tokio::test]
    async fn docker_stop_removes_the_container() {
        let Some(docker) = engine("stop") else { return };
        let stop = CancellationToken::new();
        let timer = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            timer.cancel();
        });
        let (exit, _) = go(&docker, "sleep 300", stop).await;
        assert_eq!(exit, Exit::Stopped);
        assert_eq!(
            docker.listed().await.unwrap(),
            [],
            "the container was removed"
        );
    }

    #[tokio::test]
    async fn docker_a_second_runner_on_the_same_token_leaves_running_jobs_alone() {
        let Some(first) = engine("shared") else {
            return;
        };
        let stop = CancellationToken::new();
        let running = tokio::spawn({
            let (first, stop) = (first.clone(), stop.clone());
            async move { go(&first, "sleep 300", stop).await.0 }
        });
        tokio::time::timeout(Duration::from_secs(120), async {
            while first.listed().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the job container was created");
        let second = Docker::connect(first.label.clone(), 256 * 1024 * 1024, 1.0).unwrap();
        assert_eq!(second.sweep().await.unwrap(), 0);
        assert_eq!(first.listed().await.unwrap().len(), 1);
        stop.cancel();
        assert_eq!(running.await.unwrap(), Exit::Stopped);
        assert_eq!(first.listed().await.unwrap(), []);
    }

    #[test]
    fn only_containers_past_their_deadline_are_leftovers() {
        let labels = |deadline: &str| HashMap::from([(DEADLINE.to_owned(), deadline.to_owned())]);
        assert!(!expired(Some(&labels("1000")), 999));
        assert!(expired(Some(&labels("1000")), 1000));
        assert!(expired(Some(&labels("soon")), 0));
        assert!(expired(Some(&HashMap::new()), 0));
        assert!(expired(None, 0));
    }
}
