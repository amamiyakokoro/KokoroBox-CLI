# The release executable is already stripped. Preserve the binary used to
# generate the completions on the build host, including its original build ID.
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}

Name:           kokorobox-cli
Version:        %{kbox_version}
Release:        %{kbox_revision}.%{kbox_dist}
Summary:        Command-line Kokoro subscription and local proxy client
License:        GPL-3.0-only
URL:            https://github.com/amamiyakokoro/KokoroBox-CLI
ExclusiveArch:  x86_64 aarch64
Source0:        payload.tar
Source1:        pre.sh
Source2:        post.sh
Source3:        preun.sh
Requires:       bash, ca-certificates, /usr/bin/curl, gzip, tar, /usr/bin/flock
Requires:       /usr/bin/getent, coreutils, diffutils, findutils, gawk, grep, sed
Requires(pre):  bash, coreutils, grep
Requires(post): bash, coreutils, diffutils, findutils, gawk, grep, gzip, sed, /usr/bin/flock, /usr/bin/getent
Requires(preun): bash, coreutils, grep
%if "%{kbox_dist}" == "tumbleweed"
Requires:       iproute2, shadow
Requires(post): iproute2, shadow
%else
Requires:       iproute, shadow-utils
Requires(post): iproute, shadow-utils
%endif

%description
Manage Kokoro subscriptions, rules and local proxies from a GNU/Linux
terminal. Includes the pinned Mihomo archive for offline installation.

%install
mkdir -p "%{buildroot}"
tar -xf "%{SOURCE0}" -C "%{buildroot}"

# RPM 4.14 on EL8 resolves scriptlet files relative to the build directory.
cp "%{SOURCE1}" "%{SOURCE2}" "%{SOURCE3}" .

%pre -p /bin/bash -f pre.sh
%post -p /bin/bash -f post.sh
%preun -p /bin/bash -f preun.sh

%files
%defattr(-,root,root,-)
/usr/bin/kokorobox
/usr/lib/kokorobox-cli
%doc /usr/share/doc/kokorobox-cli
%config(noreplace) /usr/share/bash-completion/completions/kokorobox
%config(noreplace) /usr/share/zsh/site-functions/_kokorobox
%config(noreplace) /usr/share/fish/vendor_completions.d/kokorobox.fish
