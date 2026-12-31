<div align="center">

<img src="docs/images/icon.png" alt="Icon of Wheelhouse" width="112">

# Wheelhouse

**Find out why a workload fails, and see what a change does before the cluster stores it**

[![CI](https://github.com/seijikohara/wheelhouse/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/seijikohara/wheelhouse/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/seijikohara/wheelhouse?label=release)](https://github.com/seijikohara/wheelhouse/releases/latest)
[![License](https://img.shields.io/github/license/seijikohara/wheelhouse)](LICENSE)

[Install](#install) | [First steps](#first-steps) | [Performance](#performance) | [Limits](#limits) | [User guide](docs/guide.md) | [Contribute](CONTRIBUTING.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/attention-dark.png">
  <img src="docs/images/attention-light.png" alt="The page Needs attention with 3 problems. A chain leads from the Deployment api to its broken container. Below the chain are the line of the log with the reason and the next steps.">
</picture>

Wheelhouse is a Kubernetes manager for Macs with Apple silicon.

- **Causes:** The page **Needs attention** lists the workloads with a problem. A chain of objects leads to the cause, and the app shows the reports of the cluster as evidence.
- **Next steps:** Each problem has an explanation in plain words and a list of what to do. If the end of the log contains a known error, Wheelhouse shows the line and the meaning of the error.
- **Review before a change:** The cluster checks a change without storing it, except for [some changes](#changes). Wheelhouse then shows the different lines and the same change as a `kubectl` command.
- **Protected contexts:** A context with a production name starts as protected. Wheelhouse refuses all changes of a protected context until you type the name of the context.
- **Comparison:** Wheelhouse compares the objects of two clusters or namespaces field by field. The comparison leaves out the values that each cluster sets itself.
- **Logs and shells:** Read the merged logs of a workload, open a shell in a container, and forward a port to your Mac.
- **Changes:** Edit the YAML of an object, and restart, scale, or roll back a workload.
- **Helm releases:** Upgrade, roll back, or uninstall a release.
- **All types:** The sidebar contains every type that the cluster can list and watch, also your custom types.

A wheelhouse is the room from which a crew steers a ship. Kubernetes is the Greek word for helmsman.

## Install

| Requirement | Value |
| --- | --- |
| Mac | Apple silicon. Wheelhouse does not support an Intel processor. |
| macOS | 14 or later. Development and tests use macOS 26, and earlier versions are untested. |

### Install with Homebrew

1. Run the command:

   ```sh
   brew install --cask seijikohara/tap/wheelhouse
   ```

2. [Approve the app](#approve-the-app).

| Task | Command |
| --- | --- |
| Update the app | `brew upgrade --cask wheelhouse` |
| Remove the app | `brew uninstall --cask wheelhouse` |
| Remove the app and your settings | `brew uninstall --zap --cask wheelhouse` |
| Install the nightly build | `brew install --cask seijikohara/tap/wheelhouse@nightly` |
| Update the nightly build | `brew upgrade --cask wheelhouse@nightly` |

- **Release:** The cask contains a new release within one day.
- **Nightly build:** The build contains the latest commit of the `develop` branch. `brew upgrade` skips the build unless you name the cask, because the build has no version.
- **One cask:** You can install only one of the two casks at the same time.

### Install without Homebrew

1. Download a build:

   | Build | Content | Download |
   | --- | --- | --- |
   | Release | The latest release, from the `main` branch | [`Wheelhouse-arm64.zip`](https://github.com/seijikohara/wheelhouse/releases/latest/download/Wheelhouse-arm64.zip) |
   | Nightly | The latest commit of the `develop` branch | [`Wheelhouse-nightly-arm64.zip`](https://github.com/seijikohara/wheelhouse/releases/download/nightly/Wheelhouse-nightly-arm64.zip) |

2. Open the archive.
3. Move **Wheelhouse** to the **Applications** folder.
4. [Approve the app](#approve-the-app).

> [!NOTE]
> Wheelhouse does not update itself. To update the app, repeat the steps.

### Approve the app

macOS blocks the first start of Wheelhouse, because Apple has not notarized the app.

- **Reason:** The notarization needs a paid Apple Developer account, which the project does not have.
- **Repetition:** macOS asks again after each update, because macOS cannot recognize two builds as the same app.

> [!IMPORTANT]
> Approve the app only if you trust the repository.

1. Open **Wheelhouse**. macOS shows a warning.
2. In the warning, select **Done**, not **Move to Trash**.
3. Open **System Settings** > **Privacy & Security**.
4. Under **Security**, select **Open Anyway** next to the message about Wheelhouse. The button disappears about one hour after step 1.
5. Enter your login password.

Apple describes the steps in [Safely open apps on your Mac](https://support.apple.com/en-us/102445).

### Verify the download

GitHub signs a record of the origin of each build.
Before you open the archive, run the command to make sure that the repository produced your download:

```sh
gh attestation verify Wheelhouse-arm64.zip --repo seijikohara/wheelhouse
```

- **Nightly build:** Use the name of the nightly archive, `Wheelhouse-nightly-arm64.zip`.
- **Error:** If the command reports an error, delete the archive, and download the archive again.

## First steps

Wheelhouse reads the same kubeconfig files as `kubectl` in your terminal.
Wheelhouse connects to a cluster only after you select a context.

1. Open **Wheelhouse**. The page **Contexts** lists the contexts of your kubeconfig files.
2. Click a context. Wheelhouse connects and shows the page **Needs attention**.
3. To see other namespaces, click the namespace at the top right.

| Goal | Action |
| --- | --- |
| Find out why a workload fails | Press <kbd>⌘1</kbd>, and read the first problem. |
| See the pods | Press <kbd>⌘2</kbd>. |
| See the details of an object | Double-click the object in a list. |
| Read the log of all pods of a workload | Open the details, and select **Logs**. |
| Change an object | Open the details, and select a command or the tab **YAML**. |
| Compare two clusters | Select **Compare** in the sidebar. |
| Find an object, a type, or a command | Press <kbd>⌘K</kbd>. |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/review-change-dark.png">
  <img src="docs/images/review-change-light.png" alt="The dialog Roll back api with two revisions, the two versions of the image in red and green, and the same change as a kubectl command">
</picture>

The [user guide](docs/guide.md) explains all pages, the result of each change, the settings, and all keyboard shortcuts.

## Privacy

Wheelhouse contains no account and no telemetry.

| Destination or program | Time | Purpose |
| --- | --- | --- |
| The API server of a context | After you connect, or after you click **Compare** | All data about the cluster. The app uses the proxy in the kubeconfig. |
| Your login shell | When the app reads the kubeconfig files | The values of `PATH` and `KUBECONFIG` |
| The authentication program in the kubeconfig, such as `aws` | When the app needs credentials for the cluster | A token or a certificate. The program can contact other servers. |
| The identity provider in the kubeconfig | When the token of an `oidc` user ends soon, and before each change by Helm | A new token, with the refresh token of the kubeconfig |
| `helm` | After you confirm a change of a release, and when you review an upgrade | The change of the release. For an upgrade, `helm` reads the chart from the location that you enter. For an `oidc` user, `helm` receives the token in its environment. |

- **Credentials:** Wheelhouse keeps tokens and certificates only in memory, and never writes them to a file.
- **Kubeconfig files:** Wheelhouse never changes a kubeconfig file.
- **Settings:** Wheelhouse stores the settings in `~/Library/Preferences/io.github.seijikohara.wheelhouse.plist`. The user guide lists [the content of the file](docs/guide.md#what-wheelhouse-stores).
- **Content of the settings:** The file contains the names and the server addresses of your contexts and the locations of your charts. The file contains no credentials.

### Values of Secrets

- **Details:** The details of a Secret hide the values. To see one value, press and hold the eye.
- **Clipboard:** **Copy the value** puts a value on the clipboard, also while the value is hidden. Other apps can read the clipboard.
- **Other places:** The YAML, the review of a change, the comparison, and the `kubectl` commands contain no values of Secrets.

> [!WARNING]
> Wheelhouse does **not** hide the values of a Helm release, which can contain passwords.
> Wheelhouse also shows the environment variables that a pod contains directly.

### Protection of a context

The protection of a context prevents mistakes in Wheelhouse only.
The protection does not replace the permissions (RBAC) of the cluster.

## Performance

| State | Measurement | Value |
| --- | --- | --- |
| The list of the contexts is open | Memory | 28 MB |
| The app is not in use | CPU time in 10 min | 0.01 s |
| On the disk | Size of the app | 38 MB |
| A list of 10,000 pods | Time until the first rows arrive | 21 ms |
| A list of 10,000 pods | Time until all rows arrive | 426 ms |
| A list of 10,000 pods | Time from a change in the cluster to the update | 7.2 ms |

A real cluster needs more time for a list, because the network adds time to each answer.

<details>
<summary>Conditions of the measurement</summary>

- **Build:** A release build on January 1, 2027. The times of the list come from a release build on December 31, 2026.
- **Mac:** Apple M2 Pro with 32 GB of memory and macOS 26.7.5
- **Memory:** The physical footprint that the command `footprint` reports
- **Memory and CPU time:** The page showed three contexts without a connection. The display slept during the measurement.
- **Times of the list:** A test program without a window read the pods from a local test cluster on an Apple M2 Pro.

</details>

## Limits

### Clusters and sign-in

- **Tested clusters:** Amazon EKS, Google GKE, and Azure AKS are untested. The tests use a local cluster with simulated nodes.
- **Authentication programs:** Wheelhouse runs the program that your kubeconfig names, but does not contain the program. Install the program in the `PATH` of your login shell.
- **Programs with questions:** Wheelhouse cannot use an authentication program that needs a terminal, because the app runs the program without a terminal.
- **Old providers:** The `gcp` and `azure` providers in a kubeconfig do not work, because Kubernetes removed both providers.
- **Certificate of an `oidc` provider:** macOS must trust the certificate of the identity provider, because Wheelhouse ignores `idp-certificate-authority` in the kubeconfig.
- **Refresh tokens for one use:** Some identity providers accept a refresh token only once. The next start of Wheelhouse then needs a new sign-in, because Wheelhouse never writes the new token to a file.

### Changes

- **Changes without a check:** The cluster does not check the rollback or the removal of a Helm release before you confirm the change. The cluster also cannot check the deletion of an object that an extension server stores.
- **Changes without an undo:** You cannot undo a restart, a deletion, a new job, or a change of a Helm release.
- **Deleted objects:** For 20 seconds after a deletion, you can create the objects again from their YAML. The new objects do not contain the data and the state of the deleted objects.

### Problems and measurements

- **Causes:** The explanations cover common causes. Wheelhouse examines only the selected namespaces and the types that you can read.
- **CPU and memory:** The values need [metrics-server](https://github.com/kubernetes-sigs/metrics-server) in the cluster, because metrics-server measures the pods and the nodes.
- **History of CPU and memory:** The history covers at most one hour and ends when you close the tab of the context. Wheelhouse keeps the history only in memory.

### Helm

- **Program `helm`:** Every change of a release needs `helm` on your Mac, because `helm` performs the change.
- **SQL storage:** Wheelhouse does not show releases that Helm stores in an SQL database. Wheelhouse reads the releases only from the cluster.
- **New releases:** Wheelhouse changes only releases that the cluster contains. To install a new release, run `helm install` in a terminal.
- **Chart repositories with a password:** Wheelhouse cannot sign in to a chart repository, because the app does not accept a password. Download the chart, and select the folder of the chart.
- **Changes of an `oidc` user:** A change fails if the change takes longer than the token of the provider lasts. `helm` receives one token at the start and cannot renew the token.

### Logs and shells

- **Size of a log:** One log contains at most 100 containers, 50,000 lines, and 64 MiB of text. The text needs memory, and each container needs a connection to the API server.
- **Letters in a shell:** Joined emoji and Arabic letters appear one by one, because the terminal draws each character in its own cell.

### App

- **Untested situations:** The input of Japanese in a shell and the sleep of a Mac during a connection are untested.
- **Languages:** The app is available only in English.
- **Clusters and plugins:** Wheelhouse does not create clusters and does not support plugins.

## Prior art

| Project | Idea |
| --- | --- |
| [Freelens](https://freelens.app) | A window for all types of a cluster, with details at the side and logs and shells at the bottom |
| [Lens](https://k8slens.dev) | Several clusters in one app, with the contexts of the kubeconfig files |
| [K9s](https://k9scli.io) | Lists that follow the cluster, and keys for frequent operations |

Wheelhouse is an independent project and contains no code from the listed products.

## License

- **Wheelhouse:** [MIT license](LICENSE)
- **Dependencies:** The app contains the licenses in `Contents/Resources/ThirdPartyLicenses.txt`.
