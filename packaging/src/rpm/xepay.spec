# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

# RPM spec that repackages the prebuilt release archives (it does not compile anything).
#
# Put these files in ~/rpmbuild/SOURCES and build:
#   xepay-linux-x64.tar.gz or xepay-linux-arm64.tar.gz   (from the GitHub release)
#   xepayd.service       (contrib/systemd/xepayd.service)
#   xepay.conf.example   (contrib/xepay.conf.example)
#   LICENSE
#   man/src/*.1 and man/src/xepay.conf.5   (the manual pages)
#   xepay.bash xepayd.bash  (contrib/completions/bash/xepay and xepayd, copied under these names)
#   _xepay _xepayd          (contrib/completions/zsh/)
#   xepay.fish xepayd.fish  (contrib/completions/fish/)
#   rpmbuild -bb packaging/src/rpm/xepay.spec
#
# The service is installed but not enabled, and /var/lib/xepay (wallet.dat) is never removed.
# Written without being run; test it on a throw-away machine first.

%global debug_package %{nil}
%global __strip /bin/true

Name:           xepay
Version:        0.3.1
Release:        1%{?dist}
Summary:        XEPAY CHAIN node, command line tool and miner
License:        Apache-2.0
URL:            https://github.com/xepay-project/xepay
%ifarch x86_64
Source0:        xepay-linux-x64.tar.gz
%endif
%ifarch aarch64
Source0:        xepay-linux-arm64.tar.gz
%endif
Source1:        xepayd.service
Source2:        xepay.conf.example
Source3:        LICENSE
Source4:        xepay.1
Source5:        xepayd.1
Source6:        xepay-miner.1
Source7:        xepay-genesis.1
Source8:        xepay.conf.5
Source9:        xepay.bash
Source10:       xepayd.bash
Source11:       _xepay
Source12:       _xepayd
Source13:       xepay.fish
Source14:       xepayd.fish
ExclusiveArch:  x86_64 aarch64
BuildRequires:  systemd-rpm-macros
Requires(pre):  shadow-utils
%{?systemd_requires}

%description
XEPAY CHAIN (XEPC) is a Proof-of-Work blockchain with account-based state and
Ed25519 signatures. This package installs the node (xepayd), the command line
tool (xepay), the miner and the genesis tool, and a systemd service.

%prep
%setup -q -c

%build
# Nothing to build: the binaries come from the release archive.

%install
install -d %{buildroot}%{_bindir}
for bin in xepay xepayd xepay-miner xepay-genesis; do
    install -m 0755 $bin %{buildroot}%{_bindir}/$bin
done
install -d %{buildroot}%{_unitdir}
sed 's#/usr/local/bin/#%{_bindir}/#' %{SOURCE1} > %{buildroot}%{_unitdir}/xepayd.service
install -d %{buildroot}%{_docdir}/%{name}
install -m 0644 %{SOURCE2} %{buildroot}%{_docdir}/%{name}/xepay.conf.example
install -d %{buildroot}%{_mandir}/man1 %{buildroot}%{_mandir}/man5
install -m 0644 %{SOURCE4} %{SOURCE5} %{SOURCE6} %{SOURCE7} %{buildroot}%{_mandir}/man1/
install -m 0644 %{SOURCE8} %{buildroot}%{_mandir}/man5/
install -d %{buildroot}%{_datadir}/bash-completion/completions
install -m 0644 %{SOURCE9} %{buildroot}%{_datadir}/bash-completion/completions/xepay
install -m 0644 %{SOURCE10} %{buildroot}%{_datadir}/bash-completion/completions/xepayd
install -d %{buildroot}%{_datadir}/zsh/site-functions
install -m 0644 %{SOURCE11} %{SOURCE12} %{buildroot}%{_datadir}/zsh/site-functions/
install -d %{buildroot}%{_datadir}/fish/vendor_completions.d
install -m 0644 %{SOURCE13} %{SOURCE14} %{buildroot}%{_datadir}/fish/vendor_completions.d/
install -d %{buildroot}%{_localstatedir}/lib/xepay

%pre
getent group xepay >/dev/null || groupadd -r xepay
getent passwd xepay >/dev/null || useradd -r -g xepay -d %{_localstatedir}/lib/xepay -s /sbin/nologin -c "XEPAY CHAIN node" xepay
exit 0

%post
%systemd_post xepayd.service

%preun
%systemd_preun xepayd.service

%postun
%systemd_postun_with_restart xepayd.service

%files
%license %{SOURCE3}
%{_bindir}/xepay
%{_bindir}/xepayd
%{_bindir}/xepay-miner
%{_bindir}/xepay-genesis
%{_unitdir}/xepayd.service
%doc %{_docdir}/%{name}/xepay.conf.example
%{_mandir}/man1/xepay.1*
%{_mandir}/man1/xepayd.1*
%{_mandir}/man1/xepay-miner.1*
%{_mandir}/man1/xepay-genesis.1*
%{_mandir}/man5/xepay.conf.5*
%{_datadir}/bash-completion/completions/xepay
%{_datadir}/bash-completion/completions/xepayd
%{_datadir}/zsh/site-functions/_xepay
%{_datadir}/zsh/site-functions/_xepayd
%{_datadir}/fish/vendor_completions.d/xepay.fish
%{_datadir}/fish/vendor_completions.d/xepayd.fish
%dir %attr(0700,xepay,xepay) %{_localstatedir}/lib/xepay

%changelog
* Mon Dec 28 2026 Aldianokto <aldianokto@proton.me> - 0.3.1-1
- Package release 0.3.1

* Thu Dec 24 2026 Aldianokto <aldianokto@proton.me> - 0.3.0-1
- Package release 0.3.0

* Wed Dec 09 2026 Aldianokto <aldianokto@proton.me> - 0.2.0-1
- Package release 0.2.0

* Wed Dec 09 2026 Aldianokto <aldianokto@proton.me> - 0.1.1-1
- Package release 0.1.1
