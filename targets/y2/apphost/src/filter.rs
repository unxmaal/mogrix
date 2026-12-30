//! What an app may not ask of the kernel, whoever it runs as.
//!
//! Most of it needs rights that an app has not got. It is refused before that, so that a fault
//! in the kernel's code behind it is out of reach too. An app that did not ask for the network
//! cannot make a socket for it, and none can make one for the system's own services: some, such
//! as Bluetooth's, do as anyone says. The kernel keeps to this until the app and all it starts
//! have ended.

use std::ptr;

/// Not in every `libc`: the two that a system with 32-bit numbers has for 64-bit time.
#[cfg(target_pointer_width = "32")]
const OF_THIS_MACHINE: &[libc::c_long] = &[404, 405];
#[cfg(not(target_pointer_width = "32"))]
const OF_THIS_MACHINE: &[libc::c_long] = &[libc::SYS_kexec_file_load];

/// Refused with EPERM, however they are asked for.
const NEVER: &[libc::c_long] = &[
    // Another process, and the machine's counters.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_perf_event_open,
    // The kernel's keys, and programs for it.
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
    libc::SYS_bpf,
    libc::SYS_userfaultfd,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // What is mounted, and views of the system.
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsmount,
    libc::SYS_fsconfig,
    libc::SYS_fspick,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_fanotify_init,
    libc::SYS_quotactl,
    // The machine itself.
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_acct,
    libc::SYS_syslog,
    libc::SYS_settimeofday,
    libc::SYS_clock_settime,
    libc::SYS_clock_adjtime,
    libc::SYS_adjtimex,
    libc::SYS_sethostname,
    libc::SYS_setdomainname,
    libc::SYS_vhangup,
];

/// As the kernel names the machine that a call is made for (`linux/audit.h`).
#[cfg(target_arch = "x86_64")]
const MACHINE: u32 = 0xc000_003e;
#[cfg(target_arch = "arm")]
const MACHINE: u32 = 0x4000_0028;

/// Where the parts of a call are in what the filter is given (`struct seccomp_data`).
const NUMBER: u32 = 0;
const MACHINE_OF_CALL: u32 = 4;
/// The lower half of the first argument, on a little-endian machine.
const FIRST_ARGUMENT: u32 = 16;
const SECOND_ARGUMENT: u32 = 24;
/// The part of a socket's type that is not a flag.
const KIND_OF_SOCKET: u32 = 0xf;

const LOAD: u32 = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
const EQUAL: u32 = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
const ANSWER: u32 = libc::BPF_RET | libc::BPF_K;

/// A program for the kernel, made before the fork, as the new process may not allocate.
pub(crate) struct Filter(Vec<libc::sock_filter>);

impl Filter {
    pub(crate) fn new(network: bool) -> Filter {
        let mut filter = Filter(Vec::new());
        filter.add(LOAD, MACHINE_OF_CALL);
        // The numbers mean something else for another one.
        filter.unless(MACHINE, libc::SECCOMP_RET_KILL_PROCESS);
        filter.add(LOAD, NUMBER);
        // The same calls again, numbered from here.
        #[cfg(target_arch = "x86_64")]
        {
            filter.jump(
                libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K,
                0x4000_0000,
                0,
                1,
            );
            filter.add(ANSWER, libc::SECCOMP_RET_KILL_PROCESS);
        }
        for &call in NEVER.iter().chain(OF_THIS_MACHINE) {
            filter.when(call as u32, refusal(libc::EPERM));
        }
        // One end of a pair cannot be connected elsewhere, but of these two kinds it can.
        filter.jump(EQUAL, libc::SYS_socketpair as u32, 0, 7);
        filter.add(LOAD, SECOND_ARGUMENT);
        filter.add(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K, KIND_OF_SOCKET);
        for kind in [libc::SOCK_DGRAM, libc::SOCK_RAW] {
            filter.when(kind as u32, refusal(libc::EACCES));
        }
        filter.add(ANSWER, libc::SECCOMP_RET_ALLOW);
        filter.unless(libc::SYS_socket as u32, libc::SECCOMP_RET_ALLOW);
        filter.add(LOAD, FIRST_ARGUMENT);
        if network {
            // The last tells which addresses there are, for names to be looked up.
            for family in [libc::AF_INET, libc::AF_INET6, libc::AF_NETLINK] {
                filter.when(family as u32, libc::SECCOMP_RET_ALLOW);
            }
        }
        filter.add(ANSWER, refusal(libc::EACCES));
        filter
    }

    fn add(&mut self, code: u32, k: u32) {
        self.jump(code, k, 0, 0);
    }

    fn jump(&mut self, code: u32, k: u32, jt: u8, jf: u8) {
        let code = code as u16;
        self.0.push(libc::sock_filter { code, jt, jf, k });
    }

    /// Answers so if what was loaded is `value`.
    fn when(&mut self, value: u32, answer: u32) {
        self.jump(EQUAL, value, 0, 1);
        self.add(ANSWER, answer);
    }

    /// Answers so if it is not.
    fn unless(&mut self, value: u32, answer: u32) {
        self.jump(EQUAL, value, 1, 0);
        self.add(ANSWER, answer);
    }

    /// Puts this process under the filter, for ever. Returns -1 on failure, with `errno` set.
    /// Async-signal-safe. New privileges must have been given up.
    pub(crate) fn install(&self) -> libc::c_int {
        let program = libc::sock_fprog {
            len: self.0.len() as libc::c_ushort,
            filter: ptr::from_ref(self.0.as_slice()).cast_mut().cast(),
        };
        // SAFETY: `program` and what it points to are valid for the call, which only reads them.
        unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) }
    }
}

const fn refusal(error: libc::c_int) -> u32 {
    libc::SECCOMP_RET_ERRNO | error as u32
}
