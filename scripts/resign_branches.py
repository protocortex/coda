# SPDX-License-Identifier: Apache-2.0
"""Re-sign local and origin branches. Run from the repository root."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile


def git(*args, data=None, env=None):
    return subprocess.run(["git", *args], input=data, stdout=subprocess.PIPE,
                          env=env, check=True).stdout


def lines(*args):
    return git(*args).decode().splitlines()


def local_heads():
    return dict(row.split() for row in lines(
        "for-each-ref", "--format=%(refname) %(objectname)", "refs/heads/"))


def remote_heads():
    return {ref: oid for oid, ref in (row.split() for row in lines(
        "ls-remote", "--heads", "origin"))}


def rewrite(old, mapping):
    headers, message = git("cat-file", "commit", old).split(b"\n\n", 1)
    env = os.environ.copy()
    parents = []
    for line in headers.splitlines():
        key, _, value = line.partition(b" ")
        if key == b"tree":
            tree = value.decode()
        elif key == b"parent":
            parents.extend(["-p", mapping[value.decode()]])
        elif key in (b"author", b"committer"):
            identity = re.fullmatch(rb"(.*) <([^>]*)> (\d+ [+-]\d{4})", value)
            if not identity:
                raise SystemExit(f"Unsupported identity in {old}")
            for field, part in zip(("NAME", "EMAIL", "DATE"), identity.groups()):
                env[f"GIT_{key.decode().upper()}_{field}"] = os.fsdecode(part)
        elif key not in (b"", b"gpgsig", b"gpgsig-sha256"):
            raise SystemExit(f"Unsupported header {key!r} in {old}")
    new = git("commit-tree", "-S", tree, *parents, data=message, env=env).decode().strip()
    git("verify-commit", new)
    raw, body = git("cat-file", "commit", new).split(b"\n\n", 1)
    expected = [b"tree " + tree.encode()]
    expected.extend(b"parent " + p.encode() for p in parents[1::2])
    expected.extend(x for x in headers.splitlines() if x.startswith((b"author ", b"committer ")))
    if body != message or raw.splitlines()[:len(expected)] != expected or old == new:
        raise SystemExit(f"Commit verification failed for {old}")
    return new


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--push", action="store_true",
                        help="rewrite and atomically replace origin branches, including local-only branches")
    args = parser.parse_args()
    os.environ["GIT_NO_REPLACE_OBJECTS"] = "1"
    if lines("remote", "get-url", "--all", "--push", "origin") != lines("remote", "get-url", "origin"):
        raise SystemExit("Expected one matching fetch and push URL")
    if lines("rev-parse", "--is-shallow-repository") != ["false"]:
        raise SystemExit("Full history required")
    local, remote = local_heads(), remote_heads()
    if not remote:
        raise SystemExit("No origin branches found")
    print(f"{len(local)} local, {len(remote)} origin, {len(local.keys() | remote.keys())} total branches")
    for ref in sorted(local.keys() - remote.keys()):
        print("Will publish", ref)
    if not args.push:
        print("Preview only. Use --push to sign and publish.")
        return
    if git("status", "--porcelain", "--untracked-files=no"):
        raise SystemExit("Commit or stash tracked changes first")
    git("fetch", "--no-tags", "origin", "+refs/heads/*:refs/remotes/origin/*")
    tips = {**remote, **local}
    for ref in local.keys() & remote.keys():
        git("merge-base", "--is-ancestor", remote[ref], local[ref])
    if remote_heads() != remote or local_heads() != local:
        raise SystemExit("Branches moved during fetch")
    backup = Path(tempfile.mkdtemp(prefix="resign-", dir=git(
        "rev-parse", "--absolute-git-dir").decode().strip()))
    print("Recovery directory", backup, flush=True)
    bundle = str(backup / "original.bundle")
    git("bundle", "create", bundle, "--all")
    git("bundle", "verify", bundle)
    for name, refs in (("local", local), ("origin", remote)):
        (backup / name).write_text("".join(f"{oid} {ref}\n" for ref, oid in refs.items()))
    mapping = {}
    with (backup / "commits").open("w") as record:
        for old in lines("rev-list", "--reverse", "--topo-order", *set(tips.values())):
            mapping[old] = rewrite(old, mapping)
            print(old, mapping[old], file=record, flush=True)
    if len(set(mapping.values())) != len(mapping):
        raise SystemExit("Distinct commits collapsed")
    if local_heads() != local or remote_heads() != remote:
        raise SystemExit("Branches moved during signing")
    leases = [f"--force-with-lease={ref}:{remote.get(ref, '')}" for ref in tips]
    specs = [f"{mapping[oid]}:{ref}" for ref, oid in tips.items()]
    git("push", "--atomic", "--no-follow-tags", *leases, "origin", *specs)
    updates = "".join(f"update {ref} {mapping[oid]} {oid}\n" for ref, oid in local.items())
    git("update-ref", "--stdin", data=updates.encode())
    if remote_heads() != {ref: mapping[oid] for ref, oid in tips.items()}:
        raise SystemExit("Remote changed after push. Check recovery directory")
    print(f"Verified {len(mapping)} commits and {len(tips)} published branches")


if __name__ == "__main__":
    main()
