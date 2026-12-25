use std::cell::Cell;
use std::path::PathBuf;

use super::super::service_plan::{Service, tests::layout};
use super::{EXTRA, Process, SELECT, any_root_id, compare, start_time, unreadable_process};

const RECORDED: &str = "\
Type=simple
Restart=on-failure
NotifyAccess=none
MainPID=4100
ExecStartEx={ path=/usr/bin/norn ; argv[]=/usr/bin/norn serve --bind 127.0.0.1:4040 --data-dir /var/lib/cell ; flags= ; start_time=[n/a] ; stop_time=[n/a] ; pid=0 ; code=(null) ; status=0/0 }
Environment=
PassEnvironment=
UnsetEnvironment=
WorkingDirectory=
RootDirectory=
RootImage=
User=cell
DynamicUser=yes
ReadWritePaths=
PrivateTmp=yes
PrivateNetwork=no
ProtectHome=yes
ProtectSystem=strict
NoNewPrivileges=yes
StateDirectoryMode=0700
StateDirectory=cell
BindPaths=
BindReadOnlyPaths=
TemporaryFileSystem=
MountImages=
ExtensionImages=
ExtensionDirectories=
Group=
SupplementaryGroups=
AmbientCapabilities=
Id=cell.service
Names=cell.service
Requires=sysinit.target system.slice -.mount cache.service
Requisite=
Wants=tmp.mount
BindsTo=
PartOf=
Upholds=
Conflicts=shutdown.target
After=tmp.mount -.mount system.slice systemd-journald.socket basic.target network.target systemd-tmpfiles-setup.service sysinit.target cache.service
OnSuccess=
OnFailure=
Triggers=
TriggeredBy=
PropagatesReloadTo=
ReloadPropagatedFrom=
PropagatesStopTo=
StopPropagatedFrom=
LoadState=loaded
ActiveState=active
SubState=running
ActiveEnterTimestampMonotonic=14706561098458
NeedDaemonReload=no
";

fn running() -> Process {
    Process {
        arguments: [
            "/usr/bin/norn",
            "serve",
            "--bind",
            "127.0.0.1:4040",
            "--data-dir",
            "/var/lib/cell",
            "",
        ]
        .join("\0"),
        executable: PathBuf::from("/usr/bin/norn"),
        executable_file: (8, 41),
        as_root: false,
        program: PathBuf::from("/usr/bin/norn"),
        program_file: (8, 41),
        started: 1_470_656_108,
    }
}

fn cell_only() -> Vec<Service> {
    layout(&[]).into_iter().take(1).collect()
}

fn passes(text: [&str; 2], process: &[Process; 2]) -> Result<(), String> {
    let (texts, processes) = (Cell::new(0_usize), Cell::new(0_usize));
    let next = |count: &Cell<usize>| count.replace(count.get().saturating_add(1)).min(1);
    compare(
        &cell_only(),
        |_, _| {
            Ok(text
                .get(next(&texts))
                .copied()
                .unwrap_or_default()
                .to_owned())
        },
        |pid, program| {
            assert_eq!((pid, program), (4100, "/usr/bin/norn"));
            process
                .get(next(&processes))
                .cloned()
                .ok_or("main process unavailable")
        },
    )
}

fn loaded(text: &str) -> Result<(), String> {
    passes([text, text], &[running(), running()])
}

fn with(property: &str, value: &str) -> String {
    let changed = RECORDED
        .lines()
        .map(|row| match row.split_once('=') {
            Some((name, _)) if name == property => format!("{name}={value}\n"),
            _ => format!("{row}\n"),
        })
        .collect::<String>();
    assert_ne!(changed, RECORDED, "{property} was not changed");
    changed
}

#[test]
fn a_recorded_healthy_service_passes_and_every_changed_property_is_refused() {
    loaded(RECORDED).unwrap();
    let changes = [
        ("Id", "other.service"),
        ("Names", "cell.service alias.service"),
        ("LoadState", "masked"),
        ("ActiveState", "reloading"),
        ("SubState", "start"),
        ("NeedDaemonReload", "yes"),
        ("MainPID", "0"),
        ("User", "root"),
        ("DynamicUser", "no"),
        ("StateDirectory", "cell shared"),
        ("StateDirectoryMode", "0755"),
        ("Type", "forking"),
        ("Type", "notify"),
        ("Restart", "no"),
        ("NoNewPrivileges", "no"),
        ("PrivateTmp", "no"),
        ("ProtectSystem", "full"),
        ("ProtectHome", "no"),
        ("PrivateNetwork", "yes"),
        ("WorkingDirectory", "/srv"),
        ("RootDirectory", "/srv"),
        ("RootImage", "/srv/image"),
        ("ReadWritePaths", "/srv"),
        ("BindPaths", "/srv"),
        ("BindReadOnlyPaths", "/srv/bin:/usr/bin:rbind"),
        ("TemporaryFileSystem", "/usr:ro"),
        ("MountImages", "/srv/image:/usr/bin/norn"),
        ("ExtensionImages", "/srv/image"),
        ("ExtensionDirectories", "/srv/extension"),
        ("Group", "adm"),
        ("SupplementaryGroups", "adm"),
        ("AmbientCapabilities", "cap_net_admin"),
        ("Environment", "MODE=test"),
        ("PassEnvironment", "MODE"),
        ("UnsetEnvironment", "MODE"),
    ];
    for (property, value) in changes {
        assert!(
            loaded(&with(property, value)).is_err(),
            "{property}={value}"
        );
    }
    let compared = changes.map(|(property, _)| property);
    for property in SELECT {
        let covered = compared.contains(property)
            || EDGES.contains(property)
            || [
                "ExecStartEx",
                "NotifyAccess",
                "After",
                "ActiveEnterTimestampMonotonic",
            ]
            .contains(property);
        assert!(covered, "{property} has no changed case");
    }
    let notify = with("Type", "notify").replace("NotifyAccess=none", "NotifyAccess=main");
    loaded(&notify).unwrap();
}

const EDGES: &[&str] = &[
    "Wants",
    "Requires",
    "Requisite",
    "PartOf",
    "StopPropagatedFrom",
    "PropagatesStopTo",
    "BindsTo",
    "Upholds",
    "Conflicts",
    "TriggeredBy",
    "Triggers",
    "OnSuccess",
    "OnFailure",
    "PropagatesReloadTo",
    "ReloadPropagatedFrom",
];

#[test]
fn every_dependency_outside_the_layout_is_refused_whatever_its_kind() {
    for property in EDGES {
        let present = RECORDED
            .lines()
            .find_map(|row| row.strip_prefix(property)?.strip_prefix('='))
            .unwrap();
        for unit in [
            "reader.service",
            "reader.target",
            "reader.socket",
            "reader.timer",
        ] {
            let changed = with(property, format!("{present} {unit}").trim());
            assert!(loaded(&changed).is_err(), "{property} {unit}");
        }
    }
    assert!(loaded(&with("Requires", "sysinit.target system.slice")).is_err());
}

#[test]
fn an_altered_start_command_is_refused() {
    for flags in [
        "no-setuid",
        "privileged",
        "ambient",
        "ignore-failure",
        "no-env-expand",
    ] {
        let changed = RECORDED.replace("; flags= ;", &format!("; flags={flags} ;"));
        assert!(loaded(&changed).is_err(), "{flags}");
    }
    for (from, to) in [
        ("path=/usr/bin/norn", "path=/usr/bin/other"),
        ("--data-dir /var/lib/cell", "--data-dir /var/lib/other"),
        (" ; flags=", ""),
        (
            "status=0/0 }",
            "status=0/0 } ; { path=/usr/bin/a ; argv[]=/usr/bin/a ; flags= ; }",
        ),
    ] {
        let changed = RECORDED.replacen(from, to, 1);
        assert_ne!(changed, RECORDED);
        assert!(loaded(&changed).is_err(), "{to}");
    }
    for property in EXTRA {
        assert!(
            loaded(&format!("{RECORDED}{property}=/usr/bin/a\n")).is_err(),
            "{property}"
        );
    }
}

#[test]
fn a_different_or_replaced_process_is_refused() {
    let other = |change: fn(&mut Process)| {
        let mut process = running();
        change(&mut process);
        process
    };
    let refused = [
        other(|p| p.executable = PathBuf::from("/usr/bin/other")),
        other(|p| p.executable_file.0 = 9),
        other(|p| p.as_root = true),
        other(|p| p.executable_file.1 = 42),
        other(|p| p.executable = PathBuf::from("/usr/bin/norn (deleted)")),
        other(|p| {
            p.executable = PathBuf::from("/usr/bin/norn (deleted)");
            p.program = p.executable.clone();
        }),
        other(|p| p.arguments = p.arguments.replace("4040", "4049")),
        other(|p| p.arguments.push_str("--extra\0")),
    ];
    for process in refused {
        assert!(passes([RECORDED; 2], &[process.clone(), process.clone()]).is_err());
        assert!(passes([RECORDED; 2], &[running(), process]).is_err());
    }
    let restarted = other(|p| p.started = 1_470_656_109);
    assert!(passes([RECORDED; 2], &[running(), restarted]).is_err());
    let later = with("ActiveEnterTimestampMonotonic", "14706561098459");
    assert!(passes([RECORDED, &later], &[running(), running()]).is_err());
}

#[test]
fn a_mount_is_refused_only_where_it_can_replace_the_program() {
    for (property, elsewhere, over) in [
        (
            "BindReadOnlyPaths",
            "/srv/a:/run/a:rbind /usr/binaries",
            "/srv/a:/run/a:rbind -/usr/bin",
        ),
        ("TemporaryFileSystem", "/run/a:ro /var", "/run/a:ro /"),
        (
            "MountImages",
            "/usr/image:/run/a:root:ro",
            "-/srv/image:/usr:root:ro",
        ),
    ] {
        loaded(&with(property, elsewhere)).unwrap();
        for value in [over, "/srv/a\\x20b:/usr/bin", "relative"] {
            let problem = loaded(&with(property, value)).unwrap_err();
            assert!(!problem.contains(value), "{property}={value}");
        }
    }
    let linked = |p: &str| {
        let mut process = running();
        process.executable = PathBuf::from(p);
        process.program = PathBuf::from(p);
        [process.clone(), process]
    };
    let mount = with("TemporaryFileSystem", "/releases");
    passes([&mount; 2], &linked("/store/norn")).unwrap();
    assert!(passes([&mount; 2], &linked("/releases/norn")).is_err());
}

#[test]
fn an_unreadable_program_and_a_reloading_type_say_what_is_missing() {
    assert_eq!(
        unreadable_process(false),
        "needs root: can't read the running program"
    );
    assert_eq!(unreadable_process(true), "main process unavailable");
    let older = RECORDED.replace("ExtensionDirectories=\n", "");
    assert_eq!(
        loaded(&older).unwrap_err(),
        "cell.service: systemd does not report ExtensionDirectories; systemd 251 or newer is required"
    );
    assert_eq!(
        loaded(&with("Type", "notify-reload")).unwrap_err(),
        "cell.service: Type=notify-reload is not supported"
    );
    loaded(&with("Group", "cell")).unwrap();
}

#[test]
fn a_root_id_is_found_in_any_of_the_four_places() {
    let status = |ids: &str| format!("Name:\tcell\nUid:\t{ids}\nGid:\t0\t0\t0\t0\n");
    assert_eq!(any_root_id(&status("992\t992\t992\t992")), Some(false));
    for ids in [
        "0\t992\t992\t992",
        "992\t0\t992\t992",
        "992\t992\t0\t992",
        "992\t992\t992\t0",
    ] {
        assert_eq!(any_root_id(&status(ids)), Some(true), "{ids}");
    }
    assert_eq!(any_root_id(&status("992")), None);
    assert_eq!(any_root_id("Name:\tcell\n"), None);
}

#[test]
fn the_start_time_is_read_after_a_name_with_spaces_and_brackets() {
    let stat =
        "4100 (a) b (c) S 1 4100 4100 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 9 0 1470656108 10 11";
    assert_eq!(start_time(stat), Some(1_470_656_108));
    assert_eq!(start_time("4100 (short) S 1"), None);
}
