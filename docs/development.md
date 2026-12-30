# Development

## Checks

Run these commands before each commit. The continuous integration runs the same
checks.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

These tests need no cluster.

## Tests with a real API server

Some tests of `wheelhouse_core` need a real API server, so `cargo test` ignores
them. The script `script/test-cluster` starts a disposable cluster for them. The
script needs a Mac with Apple silicon, and about 2 GB of free space.

1. Create an empty folder. The script downloads the servers into this folder, and
   compares their checksums.

   ```sh
   folder="$(mktemp -d)"
   script/test-cluster start "$folder"
   ```

2. Run all tests. The last test creates 10,000 pods, so it runs alone. The tests
   need about two minutes after the build.

   ```sh
   script/test-cluster test "$folder"
   ```

   To run some of the tests, add a part of their names.

   ```sh
   script/test-cluster test "$folder" drain
   ```

3. Stop the cluster. The command also deletes the data of the cluster.

   ```sh
   script/test-cluster stop "$folder"
   ```

The API server, the scheduler, and the controllers are the programs of
Kubernetes. [kwok](https://kwok.sigs.k8s.io) simulates the node and the
containers. The simulation differs from a real node in these points:

- A shell in a container runs its commands on the Mac.
- A log comes from a file that the test writes.
- A command with an error returns no exit code in the format of Kubernetes.
- The node needs about five minutes to delete 10,000 pods. During this time, new
  pods start late, and other tests can fail. Wait until `kubectl get namespaces`
  shows no old namespace, or start the cluster again.

### Safety

The tests and the script never read or change `~/.kube/config`.

- The script passes its own kubeconfig to each program.
- All servers accept only connections from the Mac.
- The tests accept only a server at `https://127.0.0.1:`.

Follow the same rules in new tests. A test that uses the settings of the
terminal could change a cluster that people use.

## Measurements

The example `measure` creates 10,000 pods in the disposable cluster, and prints
the time of the most frequent operations.

```sh
cargo run --release --package wheelhouse_core --example measure -- "$folder/kubeconfig"
```

## Images of the documentation

The example `screenshots` draws the window with an invented cluster, and saves the
images. It connects to no cluster, and it needs no permission to record the screen.

```sh
cargo run --package wheelhouse --example screenshots -- docs/images
```

To render only some of the images, add a part of their names.

```sh
cargo run --package wheelhouse --example screenshots -- docs/images review
```

With the option `--all`, the example also renders the states that the documentation
does not show. Use another folder for them.

```sh
cargo run --package wheelhouse --example screenshots -- "$(mktemp -d)" --all
```
