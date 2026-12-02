drop index pipelines_dedup_key;
create unique index pipelines_dedup_key on pipelines (repo_id, ref, commit_sha)
    where trigger <> 'manual' and status <> 'canceled';
