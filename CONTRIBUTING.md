# Contribute to Wheelhouse

The document is for Rust developers who want to change Wheelhouse.

- **Language:** Wheelhouse is a native macOS app, written in Rust.
- **User interface:** [GPUI](https://gpui.rs) draws the window on the GPU.
- **Cluster:** The app sends all requests to the API server directly. Only the review and the changes of a Helm release run the program `helm`.

## Build from source

You need [rustup](https://rustup.rs) and the Xcode Command Line Tools. `rust-toolchain.toml` selects the Rust version.

| Task | Command |
| --- | --- |
| Run the app | `cargo run --release` |
| Build `target/bundle/Wheelhouse.app` | `script/bundle` |
| Run the tests | `cargo test --workspace` |
| Run the linter | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| Format the code | `cargo fmt --all` |
| Render the images of the documentation | `cargo run -p wheelhouse --example screenshots -- docs/images` |

- **Approval:** A build on your own Mac needs no approval.
- **Missing tools:** If the build fails with `xcrun: error: invalid active developer path`, run `xcode-select --install`.
- **Kubeconfig files:** Your build reads your kubeconfig files, but connects only to a context that you select.
- **More tasks:** The document [Development](docs/development.md) describes a disposable cluster, the tests that need the cluster, and the images.

> [!WARNING]
> Never use a cluster of other people to test a change.

## Source code

The workspace has five crates:

| Crate | Content | Rule |
| --- | --- | --- |
| `crates/wheelhouse_core` | The communication with a cluster: connections, sign-in, watches, logs, shells, ports, changes, and Helm | No `unsafe` code, and no dependency on GPUI |
| `crates/wheelhouse_insight` | The explanation of problems, the relations, the comparison, and the `kubectl` and `helm` commands | No `unsafe` code, and no use of the network |
| `crates/wheelhouse_terminal` | The view of a terminal for the shells | No connection to the program in the shell |
| `crates/wheelhouse_macos` | The calls to macOS: the settings, the single instance, the position of the window, and the question before the app quits | All `unsafe` code of the workspace |
| `crates/wheelhouse` | The app: window, pages, dialogs, and settings | Changes of a cluster only through the review |

Each change of a cluster passes the same steps:

```mermaid
flowchart TD
    command["The user selects a command"]
    proposal["model/proposal.rs describes the change"]
    preview["Cluster::preview asks the cluster to check the change"]
    review["ui/dialogs/review.rs shows the differences and the command"]
    confirm{"Does the user confirm?"}
    perform["Cluster::perform compares the objects with the preview"]
    same{"Are the objects unchanged?"}
    connection["Connection checks the protection and sends the request"]
    nothing["The cluster stays as it is"]
    command --> proposal --> preview --> review --> confirm
    confirm -- Yes --> perform --> same
    confirm -- No --> nothing
    same -- Yes --> connection
    same -- No --> preview
```

### Files

| Path | Content |
| --- | --- |
| `crates/wheelhouse_core/src/protection.rs` | Refuses each request that changes a protected cluster |
| `crates/wheelhouse_core/src/connection.rs` | Sends all requests, renews the credentials, and contains the time limits |
| `crates/wheelhouse_core/src/credentials.rs` | Runs the authentication program of the kubeconfig |
| `crates/wheelhouse_core/src/oidc.rs` | Renews the tokens of the provider `oidc` in memory, and shares the tokens between all connections |
| `crates/wheelhouse_core/src/oidc/provider.rs` | Sends the requests to the identity provider |
| `crates/wheelhouse_core/src/shell_environment.rs` | Reads `PATH` and `KUBECONFIG` from the login shell |
| `crates/wheelhouse_core/src/watch.rs` | Lists the objects of a type, and follows their changes |
| `crates/wheelhouse_core/src/changes.rs` | Previews and performs the changes |
| `crates/wheelhouse_core/src/check.rs` | Asks the cluster whether it accepts a deletion or an eviction |
| `crates/wheelhouse_core/src/definition.rs` | Removes the fields that the cluster added, for the new creation of an object |
| `crates/wheelhouse_core/src/owners.rs` | Examines the owners of an object before its new creation |
| `crates/wheelhouse_core/src/drain.rs` | Removes the pods from a node |
| `crates/wheelhouse_core/src/helm.rs` | Reads the releases, and runs `helm` for the changes of a release |
| `crates/wheelhouse_core/src/helm/upgrade.rs` | Previews and performs an upgrade |
| `crates/wheelhouse_core/src/helm/folder.rs` | Identifies the files of a chart |
| `crates/wheelhouse_core/src/error.rs` | The errors with their explanations |
| `crates/wheelhouse_insight/src/diagnose` | Converts the objects and the events to findings with causes and steps |
| `crates/wheelhouse_insight/src/log_clue.rs` | The known errors in logs and their meaning |
| `crates/wheelhouse_insight/src/compare.rs` | Compares two objects, and lists the fields that the comparison ignores |
| `crates/wheelhouse_insight/src/command.rs` | Creates the `kubectl` or `helm` command of an operation, with the quotation marks of a shell |
| `crates/wheelhouse/src/engine.rs` | Separates the app from the network. The tests replace the cluster at the interface. |
| `crates/wheelhouse/src/model/proposal.rs` | The texts, the work, and the undo of each change |
| `crates/wheelhouse/src/model/secret.rs` | Hides the values of Secrets |
| `crates/wheelhouse/src/model/usage.rs` | The history of CPU and memory, with its limits |
| `crates/wheelhouse/src/settings.rs` | Reads and writes the settings, and lists the production names |
| `crates/wheelhouse/src/actions.rs` | The menus and the keyboard shortcuts |
| `crates/wheelhouse/src/quit.rs` | Asks before the app quits, and waits for the end of `helm` |
| `crates/wheelhouse/src/ui` | Draws the window |
| `crates/wheelhouse/src/ui/elements.rs` | The small elements that several parts of the window share |
| `crates/wheelhouse/src/ui/data_table.rs` | The common settings of the tables with objects and with Helm releases |
| `crates/wheelhouse/src/ui/pages/list/rows.rs` | Draws the rows, the header, and the menu of a list of objects |
| `crates/wheelhouse/src/ui/held_keys.rs` | Ignores the repeats of a key that the user still holds |
| `crates/wheelhouse/src/ui/tests` | The tests of the window |
| `crates/wheelhouse/src/testing` | The invented cluster for the tests and the images |
| `script/bundle` | Creates and signs the app bundle |
| `script/test-cluster` | Starts and stops a disposable cluster, and runs the tests that need the cluster |
| `script/third-party-licenses` | Collects the licenses of the dependencies for the app bundle |
| `.github/workflows/ci.yml` | Checks each pull request and each commit on `develop` |
| `.github/workflows/build.yml` | Tests a commit, and builds the app bundle for `nightly.yml` and `release.yml` |
| `.github/workflows/nightly.yml` | Replaces the nightly build |
| `.github/workflows/release.yml` | Publishes a release |

### Rules for a change

The first rules protect the clusters:

- **All requests through one connection:** Send each request with `Connection`. The check of the protection is part of `Connection`, so no request can miss the check.
- **A review before each change:** Open the dialog in `ui/dialogs/review.rs` for each change of a cluster. Never change a cluster directly from a click.
- **A preview for each attempt:** `Cluster::perform` accepts only the result of `Cluster::preview`, because `Cluster::perform` compares the objects. After a failure, show another preview before the next attempt.
- **No connection without the user:** The app must not connect to a cluster at the start.
- **No cluster of the developer in a test:** Tests use invented objects or the disposable cluster. A test never reads `~/.kube/config`.

The next rules protect the data of the user:

- **No credentials in errors and logs:** An error can appear on the screen or in a report. Never add a response, an argument of an authentication program, or a part of a kubeconfig file.
- **No values of Secrets on the screen:** Convert objects to text with the functions in `model/secret.rs`. Only a deliberate action of the user shows a value.
- **No write access to kubeconfig files:** Wheelhouse only reads the files.
- **Invented names in tests and images:** Never add names, addresses, or objects of a real cluster to the repository.

The last rules apply to the texts and the code:

- **A cause and a next step in each finding and error:** Use plain words. If a cause is a guess, start with `The most likely cause is`.
- **No false alarm without permission:** Before a finding says that an object is missing, the app must be able to read all objects of the type.
- **No blocking call on the main thread:** The functions of `wheelhouse_core` with a `Control` parameter wait for the cluster. Call the functions on a background thread.
- **A reason for each `unsafe` block:** Describe in a `SAFETY` comment why the call is correct.

## Components and dependencies

- **Components:** Build the window with the components of [GPUI Kit](https://gpui-kit.com). Create an own element only if GPUI Kit has no component with the function, and describe the reason in a comment.
- **Versions:** Keep each crate at its latest version. The command `cargo update --dry-run --verbose` lists the crates with a newer version.
- **Older versions:** If another crate needs an older version, write the reason above the entry in `Cargo.toml`.
- **Unused crates:** Remove each crate and each feature that the code does not use.

## Sign the app with your own certificate

By default, `script/bundle` creates an ad hoc signature, so macOS cannot recognize two builds as the same app.

A certificate from your own keychain gives your builds the same identity on your own Mac:

1. Open **Keychain Access**, and select **Keychain Access** > **Certificate Assistant** > **Create a Certificate**.
2. Enter a name, such as `Wheelhouse Development`.
3. Select the identity type **Self Signed Root**.
4. Select the certificate type **Code Signing**.
5. Run the script with the name of the certificate:

   ```sh
   CODESIGN_IDENTITY="Wheelhouse Development" script/bundle
   ```

> [!CAUTION]
> Never add a certificate or its private key to the repository.

## Branches

| Branch | Content | Effect of each new commit |
| --- | --- | --- |
| `develop` | The latest state. `develop` is the default branch. | A workflow replaces the prerelease `nightly`. |
| `main` | The released state | A workflow publishes a release with a new tag. |

To submit a change:

1. Create a branch from `develop`.
2. Write the commit messages in the format of [Conventional Commits](https://www.conventionalcommits.org).
3. Open a pull request to `develop`.
4. After the check succeeds, merge the pull request with **Squash and merge** or **Rebase and merge**.

## Publish a release

1. Open a pull request from `develop` to `main`:

   ```sh
   gh pr create --base main --head develop --title "Release" --body ""
   ```

2. After the check succeeds, merge the pull request with **Create a merge commit**.

The release workflow then tests the commit, builds the app, and creates the tag and the release.

- **Format of the tag:** `vYYYY.MM.DD-N`, for example `v2026.12.28-1`
- **Date:** The date in Japan at the start of the workflow
- **Number:** `N` counts the releases of the date and starts at 1.

| Situation | Action |
| --- | --- |
| You want to build the same commit again. | Run `gh workflow run release.yml --ref main`. The release gets the next number. |
| You want to update the cask before the daily update of the [Homebrew tap](https://github.com/seijikohara/homebrew-tap). | Run `gh workflow run update.yml --repo seijikohara/homebrew-tap`. |
| The release workflow fails. | Correct the cause, and run the workflow again. A failed workflow publishes no release. |
| The nightly workflow fails. | Correct the cause, and run the workflow again. The previous nightly build stays available. |

## Protected branches and tags

[Rulesets](https://github.com/seijikohara/wheelhouse/rules) protect the branches and the release tags.
The rules apply to everyone, including administrators.

| Ruleset | Target | Rules |
| --- | --- | --- |
| `develop` | `develop` | No deletion and no force push. A change needs a pull request, a successful check, and a linear history. |
| `main` | `main` | No deletion and no force push. A change needs a pull request, a successful check, and a merge commit. |
| `release tags` | `v*` | Nobody can move or delete a tag. |

The tag `nightly` has no protection, because each nightly build moves the tag.

## Write the documents

The [document standard](https://github.com/seijikohara/homebrew-tap/blob/main/docs/document-standard.md) applies to all apps of the Homebrew tap.
The most important rules:

- **Sentences:** Write one fact in each sentence, in the active voice, with at most 25 words.
- **Nouns:** Repeat the noun instead of a demonstrative such as `this` or `those`.
- **Facts:** State measured values and conditions. Do not state an opinion or a guess.
- **Form:** Prefer a list or a table to a long explanation.
- **README:** Describe what the app does for its user. Technical elements belong in `CONTRIBUTING.md`.
