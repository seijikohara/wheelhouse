# Development

The document is for developers who test Wheelhouse with a real API server, measure the app, or render the images. For the build and the source code, read [Contribute to Wheelhouse](../CONTRIBUTING.md).

## Run the checks

Run the following commands before each commit. The continuous integration runs the same checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

The checks need no cluster.

## Run the tests with a real API server

Some tests of `wheelhouse_core` need a real API server, so `cargo test` ignores the tests.
The script `script/test-cluster` starts a disposable cluster for the tests.

| Requirement | Value |
| --- | --- |
| Mac | Apple silicon |
| Free space | About 2 GB |
| Time for all tests | About two minutes after the build |

1. Create an empty folder, and start the cluster. The script downloads the servers into the folder, and compares their checksums.

   ```sh
   folder="$(mktemp -d)"
   script/test-cluster start "$folder"
   ```

2. Run all tests. The last test creates 10,000 pods, so the test runs alone.

   ```sh
   script/test-cluster test "$folder"
   ```

3. Stop the cluster. The command also deletes the data of the cluster.

   ```sh
   script/test-cluster stop "$folder"
   ```

To run only some of the tests, add a part of their names:

```sh
script/test-cluster test "$folder" drain
```

### Know the differences from a real cluster

The API server, the scheduler, and the controllers are the programs of Kubernetes.
[kwok](https://kwok.sigs.k8s.io) simulates the node and the containers. The simulation differs from a real node:

- **Shells:** A shell in a container runs its commands on the Mac.
- **Logs:** A log comes from a file that the test writes.
- **Exit codes:** A command with an error returns no exit code in the format of Kubernetes.
- **Deletion of many pods:** The node needs about five minutes to delete 10,000 pods. Until the end of the deletion, other pods start late, and other tests can fail.

> [!TIP]
> After the test with 10,000 pods, wait until `kubectl get namespaces` shows no old namespace, or start the cluster again.

### Protect real clusters

The tests and the script never read or change `~/.kube/config`:

- The script passes its own kubeconfig to each program.
- All servers accept only connections from the Mac.
- The tests accept only a server at `https://127.0.0.1:`.

> [!WARNING]
> Follow the same rules in each test that you add.
> A test that uses the settings of the terminal could change a cluster that people use.

## Measure the operations

The example `measure` creates 10,000 pods in the disposable cluster, and prints the time of the most frequent operations:

```sh
cargo run --release --package wheelhouse_core --example measure -- "$folder/kubeconfig"
```

## Render the images of the documentation

The example `screenshots` draws the window with an invented cluster, and saves the images.
The example connects to no cluster, and needs no permission to record the screen.

| Goal | Command |
| --- | --- |
| Render the images of the documentation | `cargo run --package wheelhouse --example screenshots -- docs/images` |
| Render only the images with `review` in their names | `cargo run --package wheelhouse --example screenshots -- docs/images review` |
| Also render the states that the documentation does not show | `cargo run --package wheelhouse --example screenshots -- "$(mktemp -d)" --all` |
| Render the window in its smallest size | `cargo run --package wheelhouse --example screenshots -- "$(mktemp -d)" --small` |

With `--all` or `--small`, use another folder than `docs/images`.
