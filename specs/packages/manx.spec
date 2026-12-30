Name:           manx
Version:        0.12.0
Release:        1%{?dist}
Summary:        Web browser for terminals and X11, with its own HTTPS
License:        GPL-2.0-only AND MIT
URL:            https://github.com/slaapliedje/manx
Source0:        manx-0.12.0.tar.gz

%description
Manx is a small web browser for old Unix workstations: manx in a terminal,
xmanx in an X11 window with pictures (GIF, PNG, JPEG, WebP). HTTPS through
its bundled BearSSL (TLS 1.2 and 1.3), HTML parsed as it streams, style
sheets (colours, boxes, floats, flexbox, grid, container queries), frames,
forms, cookies, a disk cache, gopher, RSS and Atom feeds as pages; known
advertising and tracking hosts are not asked for. manxmail and xmanxmail
read and send mail (IMAP, SMTP) with the same page engine; manxtrust
manages the certificates it trusts.

%prep
%autosetup -n manx-0.12.0

%build
# TARGET=irix: the IRIX port (os/irix). G=: no -g. PACKAGED=tdnf: the
# updater leaves updating to tdnf.
make %{?_smp_mflags} TARGET=irix CC="%{__cc}" LD="%{__cc}" \
    AR="%{__ar}" TERMLIB=-lcurses X11LIB=-lX11 \
    G= PACKAGED=tdnf \
    build/irix/manx build/irix/xmanx build/irix/manxmail build/irix/xmanxmail \
    build/irix/manxtrust

%install
for p in manx xmanx manxmail xmanxmail manxtrust; do
    install -Dpm 0755 build/irix/$p %{buildroot}%{_bindir}/$p
done

%files
%license LICENSE third_party/bearssl/LICENSE.txt
%doc README.md
%{_bindir}/manx
%{_bindir}/xmanx
%{_bindir}/manxmail
%{_bindir}/xmanxmail
%{_bindir}/manxtrust
