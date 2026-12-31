<div align="center">

<img src="docs/images/icon.png" alt="" width="112">

# Wheelhouse

**Find out why a workload fails, and see what a change does before the cluster stores it**

[![CI](https://github.com/seijikohara/wheelhouse/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/seijikohara/wheelhouse/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/seijikohara/wheelhouse?label=release)](https://github.com/seijikohara/wheelhouse/releases/latest)
[![License](https://img.shields.io/github/license/seijikohara/wheelhouse)](LICENSE)

[Install](#install) | [User guide](docs/guide.md) | [Contribute](CONTRIBUTING.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/attention-dark.png">
  <img src="docs/images/attention-light.png" alt="The page Needs attention: a chain from a Deployment to the broken container, the line of the log with the reason, and the next steps">
</picture>

Wheelhouse is a Kubernetes manager for Macs with Apple silicon.
It is a native app, written in Rust. [GPUI](https://gpui.rs) draws the window on the GPU.

A wheelhouse is the room from which a crew steers a ship. Kubernetes is the Greek word for helmsman.

- **Causes instead of states only:** The page **Needs attention** lists the workloads with a problem. A chain of objects leads to the cause, and the app shows the reports of the cluster as evidence.
- **Next steps:** Each problem has an explanation in plain words and a list of what to do. If the end of the log contains a known error, Wheelhouse shows the line and its meaning.
- **Review before a change:** The cluster checks a change without storing it. Wheelhouse then shows the different lines and the same change as a `kubectl` command. [Some changes](#limits) have no such check.
- **Protected contexts:** A context with a production name starts as protected. Wheelhouse then refuses all changes until you type the name of the context.
- **Comparison:** Compare the objects of two clusters or namespaces field by field. Values that each cluster sets itself do not appear.
- **Tools for daily work:** Read the merged logs of a workload, open a shell, forward a port, edit YAML, and upgrade or roll back Helm releases.
- **All types:** The sidebar contains every type that the cluster can list and watch, also your custom types.

## Install

You need a Mac with Apple silicon and macOS 14 or later.
Wheelhouse does not support Macs with an Intel processor.
Development and tests use macOS 26 on an Apple M2 Pro. Earlier versions are untested.

### Install with Homebrew

1. Run this command:

   ```sh
   brew install --cask seijikohara/tap/wheelhouse
   ```

2. [Approve the app](#approve-the-app).

To update the app, run `brew upgrade --cask wheelhouse`.
The cask contains a new release within one day.

To remove the app, run `brew uninstall --cask wheelhouse`.
With the option `--zap`, Homebrew also removes your settings.

For the nightly build, use the cask `seijikohara/tap/wheelhouse@nightly` instead.
It contains the latest commit of the `develop` branch.
A nightly build has no version for Homebrew, so `brew upgrade` skips it unless you name the cask.
You can install only one of the two casks.

### Install without Homebrew

1. Download one of these builds:

   | Build | Content | Download |
   | --- | --- | --- |
   | Release | The latest release, from the `main` branch | [`Wheelhouse-arm64.zip`](https://github.com/seijikohara/wheelhouse/releases/latest/download/Wheelhouse-arm64.zip) |
   | Nightly | The latest commit of the `develop` branch | [`Wheelhouse-nightly-arm64.zip`](https://github.com/seijikohara/wheelhouse/releases/download/nightly/Wheelhouse-nightly-arm64.zip) |

2. Open the archive, and move **Wheelhouse** to the **Applications** folder.
3. [Approve the app](#approve-the-app).

To update the app, repeat these steps. Wheelhouse does not update itself.

### Approve the app

Apple has not notarized Wheelhouse, so macOS blocks the first start.
Notarization needs a paid Apple Developer account, which this project does not have.
Approve the app only if you trust this repository:

1. Open **Wheelhouse**. In the warning, select **Done**, not **Move to Trash**.
2. Open **System Settings**, and select **Privacy & Security**.
3. Scroll down to **Security**, and select **Open Anyway** next to the message about Wheelhouse. The button disappears about one hour after step 1.
4. Enter your login password.

macOS asks again after each update, because it cannot recognize two builds as the same app.
[Apple describes these steps](https://support.apple.com/en-us/102445) in more detail.

### Verify the download

GitHub signs a record of the origin of each build.
To make sure that this repository produced your download, run this command before you open the archive:

```sh
gh attestation verify Wheelhouse-arm64.zip --repo seijikohara/wheelhouse
```

For the nightly build, use the name of its archive.
If the command reports an error, delete the archive and download it again.

## First steps

Wheelhouse reads the same kubeconfig files as `kubectl` in your terminal.
It connects to a cluster only after you select a context.

1. Open **Wheelhouse**. The page **Contexts** lists the contexts of your kubeconfig files.
2. Click a context. Wheelhouse connects and shows the page **Needs attention**.
3. Click the namespace at the top right to see other namespaces.

| Goal | Action |
| --- | --- |
| Find out why a workload fails | Press <kbd>⌘1</kbd>, and read the first problem |
| See the pods | Press <kbd>⌘2</kbd> |
| See the details of an object | Double-click the object in a list |
| Read the log of all pods of a workload | Open the details, and select **Logs** |
| Change an object | Open the details, and select a command or the tab **YAML** |
| Compare two clusters | Select **Compare** in the sidebar |
| Find an object, a type, or a command | Press <kbd>⌘K</kbd> |

The [user guide](docs/guide.md) explains all pages, the result of each change, the settings, and all keyboard shortcuts.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/review-change-dark.png">
  <img src="docs/images/review-change-light.png" alt="The dialog before a rollback: the revisions, the line of the image that changes, and the same change as a kubectl command">
</picture>

## Privacy and safety

Wheelhouse contains no account and no telemetry. These programs and servers take part:

| Destination or program | Time | Purpose |
| --- | --- | --- |
| The API server of a context | After you connect, or after you click **Compare** | All data about the cluster. The app uses the proxy in the kubeconfig. |
| Your login shell | When the app reads the kubeconfig files | The values of `PATH` and `KUBECONFIG` |
| The authentication program in the kubeconfig, such as `aws` | When the app needs credentials for the cluster | A token or a certificate. The program can contact other servers. |
| The identity provider in the kubeconfig | When the token of an `oidc` user expires | A new token, with the refresh token of the kubeconfig |
| `helm` | After you confirm a change of a release, and when you review an upgrade | The change of the release. For an upgrade, `helm` reads the chart from the location that you enter. For an `oidc` user, `helm` receives the token in its environment. |

**Credentials:** Wheelhouse keeps tokens and certificates only in memory. It never writes them, and it never changes a kubeconfig file.

**Settings:** Wheelhouse stores its settings in `~/Library/Preferences/io.github.seijikohara.wheelhouse.plist`.
The file contains the names and the server addresses of your contexts and the locations of your charts, but no credentials.
The user guide lists [the complete content](docs/guide.md#what-wheelhouse-stores).

**Values of Secrets:**

- The details hide the values. Press and hold the eye to see one value.
- **Copy the value** puts the value on the clipboard, also while it is hidden. Other apps can read the clipboard.
- The YAML, the review of a change, the comparison, and the `kubectl` commands contain no values of Secrets.
- The values of a Helm release are **not** hidden. They can contain passwords.
- Environment variables that a pod contains directly are not hidden.

**Protection:** The protection of a context prevents mistakes in this app only. It does not replace the permissions (RBAC) of the cluster.

## Performance

| Measurement | Value |
| --- | --- |
| Memory with the list of the contexts | 28 MB |
| CPU time in 10 minutes without use | 0.01 seconds |
| Size of the app | 36 MB |

The values come from a release build on December 31, 2026. These conditions apply:

- **Mac:** Apple M2 Pro with 32 GB of memory and macOS 26.7.5.
- **Memory:** The physical footprint that the command `footprint` reports.
- **Contexts:** Three contexts without a connection. The display slept during the measurement.

These times come from a list of 10,000 pods in a local test cluster on an Apple M2 Pro. The test program contains no window:

| Measurement | Time |
| --- | --- |
| Until the first rows arrive | 21 ms |
| Until all rows arrive | 426 ms |
| From a change in the cluster to the update | 7.2 ms |

A real cluster needs more time, because the network is slower.

## Limits

- **Tested clusters:** The tests use a local cluster with simulated nodes. Amazon EKS, Google GKE, and Azure AKS are untested.
- **Authentication programs:** Wheelhouse runs the program that your kubeconfig names. Install it, and make it available in the `PATH` of your login shell.
- **Unsupported authentication:** Wheelhouse cannot use a program that needs a terminal. The old `gcp` and `azure` providers do not work.
- **The `oidc` provider:** macOS must trust the certificate of the identity provider, because Wheelhouse ignores `idp-certificate-authority` in the kubeconfig. A change by Helm fails if it takes longer than the token of the provider lasts.
- **Refresh tokens for one use:** Some identity providers accept a refresh token only once. After Wheelhouse used the token, its next start needs a new sign-in, because Wheelhouse never writes the new token to a file.
- **Changes without a check:** The cluster does not check the rollback or the removal of a Helm release before you confirm it. It cannot check the deletion of an object that an extension server stores.
- **Changes without an undo:** You cannot undo a restart, a deletion, a new job, or a change of a Helm release. For 20 seconds after a deletion, you can create the objects again from their YAML, but without their data and their state.
- **Problems:** The explanations cover common causes. Wheelhouse examines only the selected namespaces and the types that you can read.
- **CPU and memory:** The cluster needs [metrics-server](https://github.com/kubernetes-sigs/metrics-server) for these values. The history covers at most one hour. It ends when you close the tab of the context.
- **Helm:** Wheelhouse does not show releases that Helm stores in an SQL database. Every change of a release needs the program `helm`. Wheelhouse cannot install a new release. It cannot sign in to a chart repository with a password.
- **Logs:** One log contains at most 100 containers, 50,000 lines, and 64 MiB of text.
- **Shell:** Joined emoji and Arabic letters appear one by one.
- **Untested situations:** The input of Japanese in a shell and the sleep of a Mac during a connection are untested.
- **Languages:** The app is available only in English.
- **Not included:** Wheelhouse does not create clusters or support plugins.

## Prior art

| Project | Idea |
| --- | --- |
| [Freelens](https://freelens.app) | A window for all types of a cluster, with details at the side and logs and shells at the bottom |
| [Lens](https://k8slens.dev) | Several clusters in one app, with the contexts of the kubeconfig files |
| [K9s](https://k9scli.io) | Fast lists that follow the cluster, and keys for frequent operations |

Wheelhouse is an independent project. It contains no code from these products.

## License

Wheelhouse uses the [MIT license](LICENSE).
The app bundle contains the licenses of all dependencies in `Contents/Resources/ThirdPartyLicenses.txt`.
