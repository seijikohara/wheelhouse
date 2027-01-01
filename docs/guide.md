# Use Wheelhouse

The guide is for people who installed Wheelhouse and know the basic terms of Kubernetes. For the installation, read the [README](../README.md#install).

- [Open a cluster](#open-a-cluster)
- [Protect a cluster](#protect-a-cluster)
- [Select the namespaces](#select-the-namespaces)
- [Find the cause of a problem](#find-the-cause-of-a-problem)
- [Find objects in a list](#find-objects-in-a-list)
- [Read the details of an object](#read-the-details-of-an-object)
- [Read logs](#read-logs)
- [Open a shell](#open-a-shell)
- [Forward a port](#forward-a-port)
- [Change a cluster](#change-a-cluster)
- [Compare two places](#compare-two-places)
- [Manage Helm releases](#manage-helm-releases)
- [Find a command or an object](#find-a-command-or-an-object)
- [Change the settings](#change-the-settings)
- [What Wheelhouse stores](#what-wheelhouse-stores)
- [Quit Wheelhouse](#quit-wheelhouse)
- [Solve a problem with the app](#solve-a-problem-with-the-app)
- [Keyboard shortcuts](#keyboard-shortcuts)

## Open a cluster

The page **Contexts** appears when no cluster is open. To open the page later, press <kbd>⌘T</kbd>.

The page lists the contexts of the following files:

- The files in the variable `KUBECONFIG` of your login shell
- `~/.kube/config`, if `KUBECONFIG` is empty
- The files that you add with **Add a kubeconfig file…**

| Goal | Action |
| --- | --- |
| Connect to a cluster | Click the context. |
| Find a context | Enter a part of the name or of the server address, and press <kbd>Return</kbd>. |
| Read changed kubeconfig files again | Press <kbd>⌘R</kbd> on the page **Contexts**. |
| Remove an added file from the list | Click **Remove the file from Wheelhouse**. The file itself stays. |
| Connect a tab from the last use | Select the tab, and click **Connect**. |
| Connect again after an interruption | Select **File** > **Reconnect**. |
| Use the changed credentials of a kubeconfig file | Select **File** > **Reconnect**. |
| Show the next or the previous cluster | Press <kbd>⌃Tab</kbd> or <kbd>⌃⇧Tab</kbd>. |
| Close a cluster | Click the cross on the tab, or click the tab with the middle button. The logs, shells, and forwarded ports of the cluster end. |

- **Tabs:** Each open context has a tab at the top of the window. A number on the tab shows how many problems the cluster has.
- **Many tabs:** If the tabs need more space than the window has, the tabs scroll. The tab of the shown cluster is always visible.
- **Context without verification:** The text **does not verify the server** marks a context whose kubeconfig turns off the verification. The tab of the context shows a shield.
- **Start of the app:** Wheelhouse never connects on its own at the start.
- **Local network:** On macOS 15 or later, an app needs your permission for the local network. If the cluster is in your local network, allow the access at the first connection.
- **Change of the permission:** To change your answer, open **System Settings** > **Privacy & Security** > **Local Network**.

> [!WARNING]
> A kubeconfig can turn off the verification of the server with `insecure-skip-tls-verify`.
> Another computer can then pretend to be the cluster, and read your credentials.

### Check a changed address

A change of the kubeconfig can give a context the address of another server.
Wheelhouse compares the addresses at each connection and before each command of Helm.

If the addresses differ, the connection ends, and Wheelhouse reads the contexts again:

1. Click **Select the context again**.
2. Check the address.
3. Click the context.

An open shell and changed YAML stay in the earlier tab.

### Sign in with a program

A kubeconfig file can name a program that signs you in, such as `aws` or `gke-gcloud-auth-plugin`.

- **Location:** Wheelhouse runs the program with the `PATH` of your login shell.
- **Browser:** The program can open a browser.
- **Time limit:** Wheelhouse waits for at most 5 minutes.

If the sign-in fails, Wheelhouse shows a command for the following programs:

| Program in the kubeconfig | Command |
| --- | --- |
| `aws`, `aws-iam-authenticator` | `aws sso login` |
| `gke-gcloud-auth-plugin`, `gcloud` | `gcloud auth login` |
| `kubelogin` | `az login` |
| `doctl` | `doctl auth init` |

Run the command in a terminal, and click **Try again**.

### Sign in with an identity provider

A user in a kubeconfig file can have the authentication provider `oidc`.
Wheelhouse uses the `id-token` of the user, and requests another token with the `refresh-token` in the following situations:

- The present token ends soon.
- You [change a Helm release](#change-a-release).

- **Storage:** Wheelhouse keeps the requested tokens only in memory, and never writes the tokens to the kubeconfig file.
- **Shared tokens:** All contexts with the same user share the tokens until you quit Wheelhouse.
- **Refresh tokens for one use:** Some identity providers accept a refresh token only once. After Wheelhouse used the token, `kubectl` and the next start of Wheelhouse need a new sign-in.
- **Certificate:** macOS must trust the certificate of the identity provider. Wheelhouse ignores `idp-certificate-authority` in the kubeconfig file.
- **After a new sign-in:** The next request uses the tokens in the kubeconfig file. To update all pages at once, select **File** > **Reconnect**.

The identity provider can fail to answer:

- **Time limit:** The identity provider must answer within 30 seconds.
- **Busy provider:** The identity provider can refuse a request for some time, with the HTTP status 429. Your sign-in stays valid.
- **Internal error of the provider:** The identity provider can answer with an HTTP status from 500 to 599. Your sign-in stays valid.
- **Requested pause:** If the provider requests a pause, the message shows the length of the pause.
- **Present token:** If the present token is valid, Wheelhouse uses the token until its end.
- **No valid token:** Wheelhouse does not send your request to the cluster, and the message names the provider.
- **Pause after a failure:** Wheelhouse waits before the next attempt. The first pause lasts 5 seconds, and the pauses grow up to 5 minutes.
- **End of the pauses:** A successful request, new settings in the kubeconfig file, or **File** > **Reconnect** ends the pauses.

## Protect a cluster

Wheelhouse refuses all changes of a protected context.

- **Original protection:** A context is protected from the beginning if the name contains `prod`, `prd`, or the word `live`. The capitalization has no effect.
- **The word `live`:** A name such as `delivery` does not contain the word.
- **Display:** A yellow line at the top and the button **Protected** show the protection.
- **Changed address, with your protection:** If you turned on the protection, the protection stays after a change of the address.
- **Changed address, without your protection:** If you removed the protection, the name decides again. The address can belong to another cluster.

| Operation | In a protected context |
| --- | --- |
| Read objects, logs, and events | Works |
| Forward a port | Works |
| Change, create, or delete an object | Refused |
| Open a shell or a debug container | Refused. An open shell continues. |
| Upgrade, roll back, or uninstall a Helm release | Refused |

> [!WARNING]
> The protection prevents mistakes in Wheelhouse, and does not replace the permissions (RBAC) of the cluster.
> A program that uses a forwarded port can change data behind the port.

### Change a protected cluster

1. Click **Protected**.
2. Enter the name of the context.
3. Click **Allow changes**.

The protection returns after 15 minutes, even if your Mac sleeps in between.
To return to the protection earlier, click the button at the same place again.

### Change the protection of a context

1. Press <kbd>⌘,</kbd> to open the settings.
2. Select the page **Connections**.
3. Turn the switch **Protected** of the context on or off.

Before the switch removes the protection, Wheelhouse asks for the name of the context.

## Select the namespaces

The button at the top right shows the selected namespaces. After the first connection, the namespace of the context is selected.

1. Click the button, or press <kbd>⇧⌘N</kbd>.
2. Select the namespaces:

   | Goal | Action |
   | --- | --- |
   | See one namespace | Click the namespace. |
   | See several namespaces | Select the check boxes. |
   | See everything | Click **All namespaces**. |

- **Without a list:** You need a permission to list the namespaces. Without the permission, enter the complete name, and press <kbd>Return</kbd>.
- **Effect:** Wheelhouse reads only the selected namespaces. The problems, relations, and counts contain only objects in the selected namespaces.

## Find the cause of a problem

Press <kbd>⌘1</kbd> to open the page **Needs attention**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/attention-dark.png">
  <img src="images/attention-light.png" alt="The page Needs attention with 3 problems. Each problem has a chain of objects, an explanation, and steps. The first problem also shows the line of the log with the reason.">
</picture>

Each problem has the following parts:

| Part | Content |
| --- | --- |
| Chain | The way from the workload or the entry to the cause. The link in front of the cause is broken. Click an object to open the details. |
| Title and explanation | The problem in plain words |
| **The log names a reason** | A line at the end of the log with a known error, and the meaning of the error. The part is absent if Wheelhouse knows no error in the log. |
| Steps | What to do next. Some steps have a button, such as **Show the logs of the last crash**. |
| **What the cluster reports** | The events and the fields that prove the explanation |

The page follows the cluster:

- **Broken now:** The filter shows only the objects that do not do their work.
- **Needs a look:** The filter shows only the problems that affect a part of a workload or that come soon.
- **Resolved:** A solved problem stays for 5 seconds with the mark **Resolved**.
- **Broken connection:** The page keeps the last known problems and shows **Not live since** with a time. The tab of the cluster then has another symbol.
- **Reconnect:** To connect immediately, click **Reconnect**.

Wheelhouse finds the following problems:

| Area | Problems |
| --- | --- |
| Containers | Crashes, too little memory, failed probes, slow starts, missing settings, forbidden users, and failed image downloads |
| Pods | No suitable node, evicted pods, volumes that do not mount, and network failures |
| Workloads | Rollouts that do not advance, pods that the cluster rejects, failed jobs, and schedules that do not run |
| Network | Services without pods, wrong ports, and an Ingress with a missing target |
| Nodes | Nodes that are not ready or that lack memory, disk space, or processes |
| Others | Claims without a volume, autoscalers without values, certificates that expire, and objects that do not disappear after their deletion |

> [!NOTE]
> If you have no permission to read a type, the problems of the type stay hidden. A text at the top names the type.

## Find objects in a list

The sidebar lists the types of the cluster. Click a type to see the objects.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/pods-dark.png">
  <img src="images/pods-light.png" alt="The list of 22 pods with their states and their use of CPU and memory. The details at the right side show a pod with the state CrashLoopBackOff.">
</picture>

- **Custom types:** Your custom types are in the section **Custom**.
- **Update:** The list follows the cluster.
- **Favorite types:** To keep a type at the top of the sidebar, right-click the type, and select **Keep at the top**.
- **Missing permission:** A crossed circle next to a type means that you have no permission to list the type. Point to the circle to read the reason.

| Goal | Action |
| --- | --- |
| Search | Press <kbd>⌘F</kbd>, and enter a part of the name, the namespace, or the state. All words must match. |
| Find objects by a label | Enter the end of the key and the start of the value, such as `app=web`. |
| Show only one state | Click **Failing**, **Waiting**, **Working**, or **Off** above the list. |
| Sort | Click a column. Another click reverses the order, and a third click restores the original order. |
| See more columns | Click **Show all columns**. |
| Open the details | Double-click a row, or press <kbd>Return</kbd>. |
| Select several objects | Hold <kbd>⌘</kbd> or <kbd>⇧</kbd> during the click. |
| See the commands of the selected objects | Press <kbd>⌘↓</kbd>. |
| See the commands of one object | Right-click the row. A frame marks the row, and your selection stays the same. |

- **Right-click on a selected row:** The menu applies to all selected objects.
- **Deleted objects:** An object that disappears from the list also leaves the selection. The arrow keys, <kbd>Page Up</kbd>, and <kbd>Page Down</kbd> continue at the position of the object, also with <kbd>⇧</kbd>.
- **New objects:** A new object never joins the selection, also after <kbd>⌘A</kbd>.

### Read the columns

The columns are the same as in the output of `kubectl get`. A narrow window hides some columns.

The column **State** replaces the status with a text of Wheelhouse and with a shape:

| Shape | Meaning |
| --- | --- |
| Square | Failing |
| Triangle | Waiting |
| Circle | Working |
| Line | Off |

The columns **CPU** and **Memory** need metrics-server and contain bars:

- **Bar:** The bar shows the use of a pod or a node.
- **Request and limit:** For a pod, the line in the bar is the request, and the end of the bar is the limit.
- **Yellow bar:** The use reached 90% of the limit.

If the connection breaks, the text **Not live since** and a time appear. To connect immediately, click **Reconnect**.

## Read the details of an object

The details appear at the right side. To show or hide the details, press <kbd>⌥⌘0</kbd>.

| Tab | Content |
| --- | --- |
| **Overview** | The problem of the object, the most important facts, the containers, the conditions, the labels, and the annotations |
| **Logs** | The merged log of all containers. The tab is present for pods, Services, and workloads, but not for a CronJob. |
| **Shell** | The start of a [shell](#open-a-shell). The tab is present only for pods. |
| **YAML** | The complete object. To [change the object](#edit-yaml), click **Edit**. |
| **Events** | What the cluster reported about the object. The cluster forgets an event after about one hour. |
| **Relations** | The connected objects, from the entry at the top to the node at the bottom. A missing object is yellow. |

- **Size of the relations:** The tab **Relations** shows at most three objects of each kind in a row, and only objects in the selected namespaces.
- **Environment variables:** The overview shows environment variables. If a pod contains a value directly, the value is readable.

### See the history of CPU and memory

The overview of a pod or a node shows two graphs, **CPU** and **Memory**.

- **Scale:** Each graph starts at zero.
- **Text:** The text below the graph contains the latest, the lowest, and the highest amount.
- **Latest amount:** The word **now** marks a present amount. The word **last** means that the cluster stopped the measurement of the pod or the node.
- **Start:** Wheelhouse records the use only while the context is connected.
- **End:** A graph covers at most one hour. Wheelhouse keeps the values in memory, and deletes the values when you close the tab of the context.
- **Large clusters:** With more than about 400 pods and nodes, the graphs cover a shorter time.
- **Gaps:** The line has a gap if Wheelhouse did not measure for more than 10 minutes, for example while the Mac slept.
- **No graph:** The graphs need metrics-server. If the cluster reports no use, the section shows the reason.

### See the values of a ConfigMap or a Secret

The section **Values** shows the content of a ConfigMap. For a Secret, the section shows only the size of each value.

| Goal | Action |
| --- | --- |
| See the value of a Secret | Press and hold the eye. The value disappears when you release the button. |
| Copy a value | Click **Copy the value**. The button also works while the value is hidden. |
| Change or remove a value | Click **Change the value…** or **Remove the value…**. |
| Add a value | Select **Add a value…**. |

## Read logs

Open the details of a pod, a Service, or a workload, and select **Logs**.
Wheelhouse merges the lines of all containers in the order of their time.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/logs-dark.png">
  <img src="images/logs-light.png" alt="The merged log of the Deployment web at the bottom of the window. A color marks the pod of each line, and the search marks the word search.">
</picture>

| Goal | Action |
| --- | --- |
| Search | Press <kbd>⌘F</kbd>, and enter a text. |
| See the next or the previous match | Press <kbd>⌘G</kbd> or <kbd>⇧⌘G</kbd>. |
| Hide the lines without a match | Click **Only matches**. |
| See the reason for a crash | Click **Before the last restart**. |
| Read an earlier time | Click **Latest lines**, and select another period. |
| Read only one container | Click **All containers**, and select the container. |
| Read a long line or a JSON object | Click the line. The values of a JSON object appear one below the other. |
| Return to the end of the log | Click **Newest line**. |
| Keep the log while you work in other pages | Click **Keep the log at the bottom**. |
| Wrap the lines, hide the times, or save the lines | Open the menu with the three points. |

- **Pods:** A color and the end of the name mark the pod of a line.
- **Containers:** One log contains at most 100 containers.
- **First lines:** **Latest lines** contains the last 2,000 lines of each container.
- **Number of lines:** Wheelhouse keeps at most the number of lines in the [settings](#change-the-settings), also with **All lines**.
- **Memory:** The lines of one log use at most 64 MiB.
- **Missing lines:** If older lines are missing, a text above the lines tells you. The search finds only the lines that Wheelhouse keeps.

## Open a shell

A shell can change everything that the container can reach. A [protected context](#protect-a-cluster) therefore refuses a new shell.

1. Open the details of a pod, and select **Shell**.
2. Select the container.
3. Enter a program, or keep the field empty.
4. Click **Open the shell**. The shell opens at the bottom of the window.

- **Empty field:** Wheelhouse starts `bash`, or `sh` in an image without `bash`.
- **End:** To end the shell, close the tab of the shell.
- **Hidden shell:** To hide the area at the bottom without an end of the shell, press <kbd>⌃&#96;</kbd>.

### Use an image without a shell

Some images contain no shell. Wheelhouse can add a temporary container with its own tools to the pod:

1. Open the details of the pod, and select **Shell**.
2. Below **If the image has no shell**, enter an image, or keep `busybox:1.37`.
3. Click **Start a debug container**.

> [!NOTE]
> The container stays in the description of the pod until the pod is deleted.

### Use the keyboard in a shell

| Action | Shortcut |
| --- | --- |
| Copy the selected text, paste, or select everything | <kbd>⌘C</kbd>, <kbd>⌘V</kbd>, <kbd>⌘A</kbd> |
| Clear the shell | <kbd>⌘K</kbd> |
| Move by one word | <kbd>⌥←</kbd>, <kbd>⌥→</kbd> |
| Scroll the history | <kbd>⇧</kbd> with <kbd>Page Up</kbd>, <kbd>Page Down</kbd>, <kbd>Home</kbd>, or <kbd>End</kbd> |
| Open a link | <kbd>⌘</kbd> and a click |
| Select text while a program uses the mouse | <kbd>⇧</kbd> and drag |

By default, <kbd>⌥</kbd> works as the Meta key. The [setting](#change-the-settings) **Option key in the shell** changes the effect.

With **Symbols**, <kbd>⌥</kbd> types the symbols of your keyboard layout, such as the brackets of the German layout.

## Forward a port

A forwarded port lets programs on your Mac reach a port in the cluster.

1. Select **Forward a port…** in the commands of a pod, a Service, or a workload. A Job and a CronJob do not have the command.
2. Select or enter the port of the object.
3. Enter a port of your Mac, or keep the field empty. For an empty field, the system selects a free port.
4. Click **Forward the port**.

The list at the bottom of the window shows each port with the address, the pod, and the transferred data.

| Goal | Action |
| --- | --- |
| Open the address | Click **Open in the browser**. |
| Close the port | Click **Stop**. |
| Open the port again | Click **Start again**. |

- **End of a pod:** If the pod ends, Wheelhouse uses another pod of the same Service or workload.
- **Access:** Only programs on your Mac can reach the port.
- **End of the app:** All ports close when you quit Wheelhouse. The list stays for the next start, but the ports stay closed until you click **Start again**.

## Change a cluster

Every change opens a dialog first. The cluster stays as it is until you confirm the change.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/review-change-dark.png">
  <img src="images/review-change-light.png" alt="The dialog Roll back api with two revisions, the two versions of the image in red and green, and the same change as a kubectl command">
</picture>

| Part of the dialog | Content |
| --- | --- |
| Explanation | What Kubernetes does, and how many pods the change affects |
| **The cluster refuses … now** | The objects that the cluster does not delete or evict at the moment, each with the reason. The part is present for a deletion and a drain. |
| Differences | The lines that change. The part is present for edited, applied, and rolled back objects, for values, and for each attempt after a failure. |
| **The same change in a terminal** | A `kubectl` or `helm` command that does the same. A value of a Secret appears as `<value>`. The part is absent for **Run again…**, because `kubectl` has no equal command. |

### Select a command

| Command | Result | Undo | Check by the cluster |
| --- | --- | --- | --- |
| **Restart…** | Kubernetes replaces all pods one after another. | No | Yes |
| **Scale…** | Changes the number of pods, up to 1,000. With 0, all pods stop. | Yes | Yes |
| **Roll back…** | Restores the pods of an earlier revision. | Yes | Yes |
| **Run now…** | Starts one job of a CronJob. The schedule stays the same. | No | Yes |
| **Pause…**, **Continue…** | Stops or restarts the schedule of a CronJob. A running job continues. | Yes | Yes |
| **Run again…** | Starts a copy of a job with a new name. | No | Yes |
| **Cordon…**, **Uncordon…** | Closes or opens a node for new pods. The present pods continue. | Yes | Yes |
| **Drain…** | Closes a node, and stops the pods. The pods of DaemonSets stay. | Only the closed node opens again. | Yes, each pod alone |
| **Edit**, **Apply YAML…** | Changes or creates objects. | Yes, but not after the creation of an object | Yes |
| **Add a value…**, **Change the value…**, **Remove the value…** | Changes one value of a ConfigMap or a Secret. | Yes | Yes |
| **Delete…** | Deletes the selected objects and the objects that they own. | No, but you can [create the objects again](#create-a-deleted-object-again) | Yes |

- **Namespaces and custom types:** To delete a namespace or a custom type, you must enter the name, because the deletion also removes all objects inside. You can delete only one namespace or custom type at a time.
- **Gray commands:** A command is gray if you have no permission for the command or if the context is protected. Point to a button to read the reason. A menu shows the reason at the end.
- **All namespaces:** While you see all namespaces, only the cluster checks the permissions in a namespace. The dialog shows the answer of the cluster.

### Read the check of the cluster

The cluster checks most changes with a server-side dry run.
The check applies the rules of the cluster, but the cluster does not store the result.

If the cluster rejects the change, the dialog shows the reason.
A deletion and a drain have their own rules, because the answer of the cluster can change at any time:

- **Refusal:** The dialog lists each refused object with the reason, such as a missing permission, a disruption budget, or an admission webhook. You can confirm the change anyway.
- **No answer:** The text **The cluster did not check …** names the reason. One reason is an admission webhook without support for a dry run.
- **Late answer:** The checks of all objects together take at most 10 seconds. You can then confirm the change without the missing answers.
- **Objects of extension servers:** Wheelhouse does not ask for a check, because an extension server could delete the object during the check.
- **Custom types without a readable APIService:** If you cannot read the APIService of a custom type, Wheelhouse also does not ask for a check.

### Confirm a change

- **Reviewed objects:** Wheelhouse changes only the objects that you reviewed. If another object has the same name when you confirm, the other object stays as it is, and you must review the change again.
- **Changed content:** A rollback and a change of the number of pods, of values, or of YAML also need another review if the content changed.
- **Running change:** The dialog stays open while the change runs. To end the change earlier, click **Stop**.
- **Undo:** After some changes, a message with the button **Undo** appears for 20 seconds. The undo also opens the dialog first.

> [!IMPORTANT]
> To confirm a dangerous change or a change without an undo, you must click the button.
> Unless the dialog asks for a name, the first <kbd>Return</kbd> closes the dialog and changes nothing.

The following changes are dangerous:

- A deletion, a drain, and the removal of a value
- A change of the number of pods to 0
- The use of fields that other programs manage
- Every change of a Helm release

### Continue after a failure

- **Stopped change:** A stopped change can still be in effect. The dialog tells you if the answer of the cluster is missing. Check the present state before another attempt.
- **Some failed objects:** If a change of several objects fails for some objects, the dialog shows the reasons. Wheelhouse then reads the remaining objects again, and shows the present differences.
- **Another attempt:** Read the differences before you click the button again. Another click changes only the remaining objects.

### Create a deleted object again

After a deletion, a message with the button **Create again…** appears for 20 seconds.

1. Click **Create again…**. The dialog **Apply YAML** shows the objects as before the deletion.
2. Change the text if necessary.
3. Click **Review changes…**, and read the differences.
4. Click **Apply**.

If the cluster deletes only some of the objects, the message appears when you close the dialog.
The text then also contains the objects whose result is unknown.

- **Removed fields:** The text does not contain the fields that the cluster added, such as `uid`, `resourceVersion`, `status`, and the address of a Service.
- **Lost content:** The created object starts without the data and the state of the deleted object. A created namespace is empty, and a created PersistentVolumeClaim has no files.
- **Owned objects:** The text contains only the objects that you selected. A Deployment creates the pods again.
- **Lost owners:** If the owner of an object does not exist, the created object has no reference to the owner. The review names the owner.
- **Controllers:** If a controller such as a ReplicaSet owns the object, the controller can replace the object itself. The cluster can then delete one of the two objects, and the review warns you.
- **Unreadable owners:** If Wheelhouse cannot read the owner, the reference stays, and the review shows the reason. Without the owner, the cluster deletes the created object.
- **Unfinished deletion:** The cluster can need some time to delete an object. Until then, the review reports that the cluster still deletes the object.

The text **(hidden)** stands for each value of a Secret:

- **Hidden values:** Wheelhouse keeps the values in memory until you close the dialog. The review fills in the values.
- **Condition:** Keep the name, the namespace, and the keys of the Secret.
- **Renamed keys:** For a renamed key, enter the value again.
- **Copy of `kubectl apply`:** For another name or namespace, the created Secret has no annotation `kubectl.kubernetes.io/last-applied-configuration`. The next `kubectl apply` adds the annotation.

### Edit YAML

1. Open the details of an object, and select **YAML**.
2. Click **Edit**, and change the text.
3. Click **Review changes…**, and read the differences.
4. Click **Apply**.

- **Changed fields:** Wheelhouse changes only the fields that you edited.
- **Another edit:** To edit the text again, click **Cancel** in the review.
- **Unfinished edit:** If you leave the object, Wheelhouse asks before it discards your changes.
- **Values of a Secret:** The text **(hidden)** stands for each value. To keep a value, keep the text. Write other values in Base64.
- **Renamed keys:** If you rename a key, enter the value again. Wheelhouse fills in a hidden value only for the original key.

### Apply YAML

1. Select **File** > **Apply YAML…**.
2. Paste the objects, or click **Read a file…**.
3. Click **Review changes…**, and read the differences.
4. Click **Apply**.

- **One time:** The text can contain each object only once.
- **Another edit:** Your text stays open until the cluster accepts the text. To edit the text again, click **Cancel** in the review.
- **Unfinished deletion:** If the cluster already deletes an object, the review shows a warning. You can still apply the text, for example to remove a finalizer.
- **Conflict:** If another program manages a field, the cluster reports a conflict. To replace the value anyway, turn on **Take over the fields that other programs manage**.

### Drain a node

1. Select **Drain…** in the commands of the node.
2. Read the list of the pods that the drain stops.
3. To allow an effect of the drain, select the check box of the effect.
4. Click **Drain**.

The drain has two effects that you must allow separately:

- Pods lose their temporary files.
- Pods without a workload do not start again.

The following rules apply to a drain:

- **Order of the answers:** The list of the pods appears first, and the answers of the cluster follow. You can start the drain before the answers.
- **Check:** The cluster checks each pod alone. A disruption budget can therefore allow each pod, but not all pods at the same time.
- **Disruption budgets:** A drain respects the disruption budgets. For each pod that waits, the dialog shows the answer of the cluster, such as the name of the disruption budget.
- **Stop:** To end a running drain, click **Stop**. The node stays closed for new pods.
- **Interrupted network:** During a short interruption of the network, the drain continues to try. After two minutes without an answer, the drain stops, and the node stays closed.

If a drain stops, the dialog names the pods that still run:

| Goal | Action |
| --- | --- |
| Allow new pods on the node | Click **Uncordon…**, or run the `kubectl` command in the dialog. |
| Drain the node again | Read the present list of pods, and allow the effects again. |

## Compare two places

The page **Compare** shows the different fields of the same objects in two clusters or namespaces.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/compare-dark.png">
  <img src="images/compare-light.png" alt="The comparison of the Deployments in staging and production: 3 different, 2 only in staging, and 1 equal. A table shows the fields of api, checkout, and web with both values.">
</picture>

1. Select **Compare** in the sidebar.
2. Select the type. To compare only one object, enter the name of the object.
3. Select a context and enter a namespace on each side.
4. Click **Compare**. Wheelhouse connects to the other context, and only reads from the other context.

- **Names:** Wheelhouse compares objects with the same name. Pods with random names therefore appear on one side only.
- **Values of the cluster:** The result leaves out the values that each cluster sets, such as the state, the times, and the addresses.
- **Secrets:** Different values of Secrets appear as **Hidden value**.
- **Size:** The page shows at most 500 names and 40 lines of a value.
- **Update:** The page does not follow the clusters. To update the page, click **Compare** again.
- **Context without verification:** The text **does not verify the server** marks a selected context that accepts every certificate.
- **Changed address:** If a context leads to another server, Wheelhouse removes the selection of the context. Check the address, and select the context again.

## Manage Helm releases

Press <kbd>⌘6</kbd> to see the Helm releases in the selected namespaces.

- **Permissions:** Wheelhouse reads the releases from the Secrets and the ConfigMaps of the cluster, so you need the permission to read both types. Without one of the permissions, a message above the list names the missing type.
- **Equal names:** If both types contain a release with the same name, the list shows **Secrets** or **ConfigMaps** next to the name.
- **Update:** The page does not follow the cluster. To update the page, press <kbd>⌘R</kbd>.
- **Narrow window:** A narrow window hides columns in the following order: **App version**, **Revision**, **Chart**, **Updated**, **Namespace**, and **State**. The details of a release show all values.
- **Unreadable releases:** The state **Unreadable** means that the content of the Secret or ConfigMap is damaged or belongs to another release.
- **Unreadable revisions:** Wheelhouse does not change an unreadable release, or a release with an unreadable revision. The details show the reason.

| Tab of a release | Content |
| --- | --- |
| **Overview** | The chart, the versions, the type of the objects that contain the release, the last change, and the notes of the chart |
| **Values** | **Your values** and **Defaults of the chart** |
| **Manifest** | The objects of the release. The values of Secrets are hidden. |
| **History** | All revisions. **Changes since this revision** shows the different values and objects. |

> [!WARNING]
> Wheelhouse does not hide passwords in the tab **Values**.

### Change a release

A change of a release needs the program `helm` in the `PATH` of your login shell. To install the program, run `brew install helm`.

| Command | Result |
| --- | --- |
| **Upgrade…** | Helm installs [another version of the chart or other values](#upgrade-a-helm-release), and creates a new revision. |
| **Roll back…** next to a revision | Helm installs the objects of the revision again, and creates a new revision. |
| **Uninstall…** | Helm deletes all objects of the release and the history of the release. |

- **Other changes:** An upgrade or a rollback can remove changes that Helm did not make.
- **Check:** The cluster does not check a rollback or a removal before you confirm the change.
- **Undo:** Wheelhouse offers no undo for the three changes. After an upgrade, you can return to the previous revision with **Roll back…**.
- **Storage:** Wheelhouse selects the storage of the release for `helm` with the variable `HELM_DRIVER`.

For a user with the authentication provider `oidc`, Wheelhouse gives a token to `helm` with the variable `HELM_KUBETOKEN`. `helm` cannot renew the token:

- **Before each change:** Wheelhouse requests another token. If the request fails, `helm` uses the present token until its end.
- **Less than 15 minutes until the end:** The change does not start, and the dialog shows the time at which the sign-in ends. To start the change, click the button again.
- **End during a change:** The change fails, and Helm cannot store the state of the release. After an upgrade, the release can keep the state `pending-upgrade`. [Repair the release](#repair-a-release-after-an-interrupted-change).

### Upgrade a Helm release

1. Select the release, and click **Upgrade…**.
2. Enter the location of the chart.
3. Enter the version of the chart. An empty field selects the latest version.
4. Edit your values. The defaults of the chart apply to all other values.
5. Click **Review changes…**. Helm reads the chart, and the cluster checks the objects without a change.
6. Read the differences, and click **Upgrade**.

A release does not contain the location of the chart, so Wheelhouse remembers the location for each release:

| Location | Example | Chart |
| --- | --- | --- |
| A chart repository | `https://charts.example.com` | The chart with the same name as the chart of the release. An address with `http://` is also possible. |
| A registry | `oci://registry.example.com/charts/web` | The chart at the address |
| A folder on your Mac | `/Users/me/charts/web` | The chart in the folder. The folder contains one version. |

The review shows the effect of the upgrade:

- **Differences:** The differences compare the latest revision with the next revision. The values of Secrets are hidden, but your own values are not.
- **Hooks:** The review names the objects that Helm creates only during the upgrade. The differences do not contain the objects of hooks.
- **Random values:** Helm creates the objects again for the upgrade. A random value of the chart then differs from the review.
- **Replaced version:** Wheelhouse does not detect another chart with the same version in a repository or a registry.
- **Your values:** Wheelhouse gives your values to `helm` directly, without a file.

The following rules apply to a folder:

- **Changed folder:** If a file in the folder changed after the review, Wheelhouse does not run the upgrade. Click **Cancel**, and review the changes again.
- **Files outside the comparison:** Wheelhouse does not compare `.git` at the top of the folder, and `.DS_Store` in all folders. A change of `.git` or `.DS_Store` does not stop the upgrade.
- **Files in `.helmignore`:** Wheelhouse compares the files that `.helmignore` excludes.
- **Size:** Wheelhouse compares at most 10,000 files and folders with 100 MiB, and refuses a larger folder.

A chart can need a password:

- **Registry:** Sign in with `helm registry login` in a terminal.
- **Repository:** Wheelhouse does not accept a password in the location. Download the chart, and select the folder of the chart.

### Stop a change by Helm

The button **Stop** ends a running change:

| Change | Effect of **Stop** | State of the release |
| --- | --- | --- |
| Upgrade | Helm has 10 seconds to store the state of the release. | The release gets the state `failed`, and can contain a part of the change. You can change the release again. |
| Upgrade that does not end | After the 10 seconds, Wheelhouse ends `helm`. | The release keeps the state `pending-upgrade`, and Helm refuses the next upgrade. |
| Rollback | Wheelhouse asks first, because Helm ends at once. | The release can keep the state `pending-rollback`. Helm refuses an upgrade until another rollback succeeds. |
| Removal | Wheelhouse asks first, because Helm ends at once. | The release can keep the state `uninstalling` and a part of the objects. To delete the rest, uninstall the release again. |

Before you change the release again, read the state with `helm history`.

### Repair a release after an interrupted change

A release can keep one of the following states after a stop of Helm or after the end of the sign-in:

| State | Solution |
| --- | --- |
| `pending-upgrade` | Open the tab **History**, and click **Roll back…** next to the revision before the upgrade. Helm then accepts an upgrade again. |
| `pending-rollback` | Click **Roll back…** next to the same revision again. Helm then accepts an upgrade again. |
| `uninstalling` | Click **Uninstall…** again. Helm deletes the objects that are left. |

The second removal can fail if the first removal deleted an object that a hook of the chart needs.
To delete the objects without the hooks, run the following command in a terminal:

```sh
helm uninstall <release> --namespace <namespace> --no-hooks
```

## Find a command or an object

Press <kbd>⌘K</kbd>, and enter a part of a name.

- **Content:** The list contains commands, types, objects, and contexts, with at most 100 results.
- **Objects:** The objects come from the selected namespaces, and only from the types that Wheelhouse examines for problems. To find an object of another type, open the list of the type.

## Change the settings

Press <kbd>⌘,</kbd> to open the settings. The search field above the two pages finds a setting by its name.

The page **General** contains the settings of the app:

| Setting | Values | Default | Effect |
| --- | --- | --- | --- |
| **Text size** | 12 to 22 | 16 | The size of the text. The setting shows the size in percent. |
| **Latest lines of a log** | 5,000, 10,000, 25,000, or 50,000 | 50,000 | The number of lines that Wheelhouse keeps in memory for each log |
| **CPU and memory** | 15 seconds, 30 seconds, 1 minute, or 5 minutes | 30 seconds | The time between two measurements of the pods and the nodes |
| **Option key in the shell** | Meta or Symbols | Meta | **Meta** sends commands such as <kbd>⌥B</kbd> to the shell. **Symbols** types the characters of your keyboard layout. |

The page **Connections** contains the settings of the clusters:

| Setting | Values | Default | Effect |
| --- | --- | --- | --- |
| **Kubeconfig files** | Files | None | More files for the page **Contexts**. Wheelhouse never changes the files. |
| **Contexts** | Color and protection | By the name | The color and the [protection](#protect-a-cluster) of each context |

The menu above a log contains two more settings: **Wrap long lines** and **Show the times**.

## What Wheelhouse stores

Wheelhouse stores the settings in `~/Library/Preferences/io.github.seijikohara.wheelhouse.plist`:

| Subject | Content |
| --- | --- |
| Settings | The text size, the settings of the logs, the time between two measurements, and the effect of <kbd>⌥</kbd> in a shell |
| Kubeconfig files | The paths of the files that you added |
| Each context | The name, the server address, the protection, the color, the last connection, and the selected namespaces |
| Each Helm release that you upgraded or reviewed | The namespace, the name, the type of the storage, and the location of the chart |
| Window | The size, the position, the open tabs, and the types that you keep at the top of the sidebar |
| Forwarded ports | The ports with the names of their objects |

- **Absent content:** The file contains no credentials, no logs, and no content of objects.
- **Lock file:** The file `io.github.seijikohara.wheelhouse.lock` in the temporary folder of your account (`$TMPDIR`) contains the process ID of the running app. Wheelhouse locks the file, and therefore runs only once.
- **Other files:** Wheelhouse writes other files only when you save the lines of a log.
- **Unreadable settings:** If Wheelhouse cannot read the settings, the app protects every context. The unreadable text stays in the same file, with the key `settings.damaged`.
- **Protection after unreadable settings:** To remove the protection of a context, use the settings of the app.

To delete the settings, quit Wheelhouse, and run the command:

```sh
defaults delete io.github.seijikohara.wheelhouse
```

All contexts then get their original protection.

## Quit Wheelhouse

If you close the window, the app quits. The app asks first in the following cases:

- A change is still running.
- You did not apply changed YAML or changed values of a Helm release.
- A shell is open.

If you quit during a change by Helm, the app waits for the end of `helm`:

- **During an upgrade:** Wheelhouse asks first. After you confirm, Wheelhouse stops the upgrade in the same way as [**Stop**](#stop-a-change-by-helm).
- **During a rollback or a removal:** A message shows that Wheelhouse waits, and the app quits after a successful change. If the change fails, the app stays open.
- **Immediate end:** To end a rollback or a removal at once, click **Stop Helm and quit**.
- **Start during the wait:** If you open Wheelhouse while it waits without a window, the app starts again after the end of `helm`.

## Solve a problem with the app

A dialog or a page shows the text of an error. A part of the text comes from the cluster or from a program.

### Kubeconfig files and sign-in

| Message | Solution |
| --- | --- |
| **No clusters yet** | Add a kubeconfig file. If you use `KUBECONFIG`, set the variable in the configuration of your login shell. |
| **… cannot be read** | Correct the kubeconfig file. The message names the line and the column of an error in the text. |
| **The context … leads to … now** | The kubeconfig file changed after you selected the context. Click **Select the context again**, check the address, and connect again. |
| **The kubeconfig turns off the check of the certificate** | Another server can pretend to be the API server. To accept the risk, close the cluster, press <kbd>⌘R</kbd> on the page **Contexts**, and select the context again. |
| **The program … is not installed** | Install the program. Make sure that your login shell finds the program in the `PATH`. |
| **… returned no credentials** | [Sign in](#sign-in-with-a-program) in a terminal, and click **Try again**. |
| **`oidc` returned no credentials** | Sign in with the program that writes the kubeconfig file, and select **File** > **Reconnect**. |
| **The program needs a terminal** | Use another way to sign in. Wheelhouse cannot show the questions of a program. |
| **Kubernetes removed the authentication provider …** | Create the context again with the current tools of your cloud. |
| **The cluster rejected your credentials** | Sign in again, and select **File** > **Reconnect**. |
| **You have no permission** | Ask the administrator of the cluster for the permission. |

### Network

| Message | Solution |
| --- | --- |
| **The identity provider … cannot be reached** | Check the network and the VPN. The cluster did not receive the request, so a change is not in effect. |
| **The identity provider … is busy** | Wait for the time in the message, and try again. A new sign-in is not necessary. The cluster did not receive the request, so a change is not in effect. |
| **The identity provider … answered with the HTTP status …** | Wait for the time in the message, and try again. A new sign-in is not necessary. The cluster did not receive the request, so a change is not in effect. |
| **… cannot be reached** | Check the network, the VPN, and the proxy in the kubeconfig. |
| **The certificate of … is not trusted** | Correct the certificate authority in the kubeconfig. |
| **Another program uses the port …** | Select another port of your Mac, or keep the field empty. |
| **macOS reserves the port …** | Select a port above 1023. |
| **No pod became ready for the connection** | Find out why the pods are not ready on the page **Needs attention**. |

### Changes and Helm

| Message | Solution |
| --- | --- |
| **The context … is protected** | [Allow changes](#change-a-protected-cluster) for some time. |
| **… The change did not run. Review it again** | The object is not the object that you reviewed. Read the present differences in the dialog before the next attempt. |
| **… The change did not run. Review it again**, for a Helm release | Close the dialog, and press <kbd>⌘R</kbd>. For an upgrade, click **Cancel**, and then click **Review changes…** again. |
| **The change can be in effect** | The app sent the change, but the answer is missing. Read the object again before you repeat the change. |
| **The drain stopped**, **You stopped the drain** | The node stays closed. [Drain the node again](#drain-a-node), or allow new pods with **Uncordon…**. |
| **Install helm to change a release.** | Run `brew install helm`, and open the release again. |
| **The location of a chart cannot contain …** | Remove the user name, the password, or the token from the address. [Sign in](#upgrade-a-helm-release) with `helm` instead, or select a folder. |
| **The program helm returned an unknown answer** | Run `brew upgrade helm`, and review the upgrade again. |

### Measurements, logs, and shells

| Message | Solution |
| --- | --- |
| **The cluster reports no resource usage** | Install [metrics-server](https://github.com/kubernetes-sigs/metrics-server) in the cluster. |
| **The image has no shell** | [Start a debug container](#use-an-image-without-a-shell). |
| **No log before a restart** | The container did not restart, or the node deleted the earlier log. |

If the message does not help, [report the problem](https://github.com/seijikohara/wheelhouse/issues).

> [!WARNING]
> Remove the names and the addresses of your clusters from the report.

## Keyboard shortcuts

The following shortcuts work in the whole app:

| Action | Shortcut |
| --- | --- |
| Show **Needs attention** | <kbd>⌘1</kbd> |
| Show the pods, Deployments, Services, or nodes | <kbd>⌘2</kbd>, <kbd>⌘3</kbd>, <kbd>⌘4</kbd>, <kbd>⌘5</kbd> |
| Show the Helm releases | <kbd>⌘6</kbd> |
| Find a command or an object | <kbd>⌘K</kbd> |
| Open a context | <kbd>⌘T</kbd> |
| Show the next or the previous cluster | <kbd>⌃Tab</kbd>, <kbd>⌃⇧Tab</kbd> |
| Select the namespaces | <kbd>⇧⌘N</kbd> |
| Search in a list or in a log | <kbd>⌘F</kbd> |
| Show the next or the previous match in a log | <kbd>⌘G</kbd>, <kbd>⇧⌘G</kbd> |
| Read a list again | <kbd>⌘R</kbd> |
| Show or hide the details | <kbd>⌥⌘0</kbd> |
| Show or hide the logs, shells, and ports | <kbd>⌃&#96;</kbd> |
| Open the settings | <kbd>⌘,</kbd> |
| Larger text, smaller text, original size | <kbd>⌘+</kbd>, <kbd>⌘−</kbd>, <kbd>⌘0</kbd> |
| Close the window and quit | <kbd>⌘W</kbd> or <kbd>⌘Q</kbd> |
| Minimize the window | <kbd>⌘M</kbd> |
| Hide Wheelhouse, or hide the other apps | <kbd>⌘H</kbd>, <kbd>⌥⌘H</kbd> |
| Go to the next or the previous control | <kbd>Tab</kbd>, <kbd>⇧Tab</kbd> |
| Close a dialog | <kbd>Esc</kbd>. The dialog of a running change closes at the end of the change. |

The sidebar, the tabs, and each list are one control for <kbd>Tab</kbd>. The following shortcuts work in the sidebar and in the tabs:

| Action | Shortcut |
| --- | --- |
| Go to the next or the previous entry of the sidebar | <kbd>↓</kbd>, <kbd>↑</kbd> |
| Go to the next or the previous tab | <kbd>→</kbd>, <kbd>←</kbd> |
| Go to the first or the last entry or tab | <kbd>Home</kbd>, <kbd>End</kbd> |
| Open the entry or the tab | <kbd>Return</kbd> or <kbd>Space</kbd> |

The following shortcuts work in a list:

| Action | Shortcut |
| --- | --- |
| Select the next or the previous row | <kbd>↓</kbd>, <kbd>↑</kbd> |
| Add the next or the previous row to the selection | <kbd>⇧↓</kbd>, <kbd>⇧↑</kbd> |
| Move by the visible rows | <kbd>Page Down</kbd>, <kbd>Page Up</kbd> |
| Select the first or the last row | <kbd>Home</kbd>, <kbd>End</kbd> |
| Extend the selection to the first or the last row | <kbd>⇧Home</kbd>, <kbd>⇧End</kbd> |
| Select all rows | <kbd>⌘A</kbd> |
| Open the details | <kbd>Return</kbd> |
| Copy the names of the selected objects | <kbd>⌘C</kbd> |
| See the commands of the selected objects | <kbd>⌘↓</kbd> |
| Delete the selected objects after a confirmation | <kbd>⌘⌫</kbd> |

The section [Use the keyboard in a shell](#use-the-keyboard-in-a-shell) lists the shortcuts of a shell.
