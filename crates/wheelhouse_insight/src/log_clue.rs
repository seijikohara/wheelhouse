//! The meaning of common errors in logs.

/// The number of lines at the end that can explain a crash. Earlier lines often
/// contain errors that the program survived.
const MAX_LINES: usize = 50;

/// An error in a log that has a known meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogClue {
    /// The line of the log.
    pub line: String,
    /// What the line means, and what to check.
    pub explanation: String,
}

/// The texts in lower case, and their meaning. The first match in a line wins, so
/// precise texts come first.
const CLUES: [(&[&str], &str); 13] = [
    (
        &["exec format error"],
        "The program was built for another type of processor than the node has. Build the image \
         for the architecture of the node.",
    ),
    (
        &["outofmemoryerror", "heap out of memory"],
        "The program used up its own heap. Raise the heap size of the program, and keep it below \
         the memory limit of the container.",
    ),
    (
        &["address already in use", "eaddrinuse"],
        "Another process in the pod already uses the port. Check that two containers of the pod do \
         not listen on the same port.",
    ),
    (
        &[
            "no such host",
            "name or service not known",
            "temporary failure in name resolution",
            "could not translate host name",
            "getaddrinfo",
            "unknownhostexception",
        ],
        "The program could not find the address of a server by its name. Check the spelling of the \
         host name, and that the Service exists in the namespace.",
    ),
    (
        &["connection refused", "econnrefused"],
        "A server that the program needs does not accept connections. Check that the server runs, \
         and that the host and the port are correct.",
    ),
    (
        &[
            "connection timed out",
            "i/o timeout",
            "etimedout",
            "connect timed out",
        ],
        "A server that the program needs did not answer. Check the network policies, the firewall, \
         and the address of the server.",
    ),
    (
        &[
            "password authentication failed",
            "access denied for user",
            "authentication failed",
            "invalid credentials",
        ],
        "A server rejected the user name or the password. Check the Secret with the credentials.",
    ),
    (
        &[
            "x509:",
            "certificate has expired",
            "certificate verify failed",
            "unable to get local issuer certificate",
            "certpathbuilderexception",
        ],
        "The program does not trust the certificate of a server. Check the expiry date of the \
         certificate, and that the image contains the issuer.",
    ),
    (
        &["read-only file system", "erofs"],
        "The program writes to a folder that is read-only. Mount an `emptyDir` volume at the folder.",
    ),
    (
        &["no space left on device", "enospc"],
        "A volume or the disk of the node is full. Delete data, or enlarge the volume.",
    ),
    (
        &["permission denied", "eacces", "operation not permitted"],
        "The user of the container may not access a file or a port. Check `securityContext`, and \
         the owner of the files in the image and in the volumes.",
    ),
    (
        &[
            "cannot find module",
            "modulenotfounderror",
            "classnotfoundexception",
            "noclassdeffounderror",
            "error while loading shared libraries",
        ],
        "A library is missing in the image. Check the steps that build the image.",
    ),
    (
        &[
            "no such file or directory",
            "enoent",
            "filenotfounderror",
            "filenotfoundexception",
        ],
        "The program needs a file that does not exist. Check the path, and the volumes that the \
         container mounts.",
    ),
];

/// Looks for an error with a known meaning at the end of a log.
///
/// The last matching line wins, because a program usually reports the reason of its
/// end last.
pub fn explain_log(log: &str) -> Option<LogClue> {
    log.lines().rev().take(MAX_LINES).find_map(|line| {
        let lower = line.to_lowercase();
        let (_, explanation) = CLUES
            .iter()
            .find(|(texts, _)| texts.iter().any(|text| lower.contains(text)))?;
        Some(LogClue {
            line: line.trim().to_owned(),
            explanation: (*explanation).to_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_known_error_wins() {
        let log = "open /tmp/cache: no such file or directory\n\
                   starting\n\
                   dial tcp: lookup db on 10.0.0.10:53: no such host \n\
                   goodbye\n";
        let clue = explain_log(log).unwrap();
        assert_eq!(
            clue.line,
            "dial tcp: lookup db on 10.0.0.10:53: no such host"
        );
        assert!(
            clue.explanation.contains("host name"),
            "{}",
            clue.explanation
        );
    }

    #[test]
    fn errors_of_common_languages_have_an_explanation() {
        for (line, word) in [
            ("exec /app: exec format error", "processor"),
            ("java.lang.OutOfMemoryError: Java heap space", "heap"),
            (
                "Error: listen EADDRINUSE: address already in use :::80",
                "port",
            ),
            ("java.net.UnknownHostException: db", "host name"),
            ("connect ECONNREFUSED 10.0.0.1:5432", "accept"),
            ("dial tcp 10.0.0.1:5432: i/o timeout", "answer"),
            (
                "FATAL: password authentication failed for user \"a\"",
                "Secret",
            ),
            (
                "Access denied for user 'a'@'10.0.0.1' (using password: YES)",
                "Secret",
            ),
            (
                "x509: certificate signed by unknown authority",
                "certificate",
            ),
            (
                "OSError: [Errno 30] Read-only file system: '/app/a'",
                "emptyDir",
            ),
            ("write /data/a: no space left on device", "full"),
            ("listen tcp :80: bind: permission denied", "securityContext"),
            ("ModuleNotFoundError: No module named 'flask'", "library"),
            (
                "open /etc/app/config.yaml: no such file or directory",
                "volumes",
            ),
        ] {
            let clue = explain_log(line).unwrap_or_else(|| panic!("{line}"));
            assert!(
                clue.explanation.contains(word),
                "{line}: {}",
                clue.explanation
            );
        }
    }

    #[test]
    fn other_lines_have_no_explanation() {
        assert_eq!(explain_log(""), None);
        assert_eq!(explain_log("listening on port 8080\nready"), None);
        let old = format!("connection refused\n{}", "ready\n".repeat(MAX_LINES));
        assert_eq!(explain_log(&old), None);
    }
}
