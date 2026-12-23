PORTNAME=	teatime
CATEGORIES=	sysutils
MASTER_SITES=	https://github.com/nkoster/teatime/releases/download/v${DISTVERSION}/

MAINTAINER=	ports@FreeBSD.org
COMMENT=	Native terminal emulator and persistent session multiplexer
WWW=		https://github.com/nkoster/teatime

LICENSE=	MIT
LICENSE_FILE=	${WRKSRC}/LICENSE

ONLY_FOR_ARCHS=	aarch64 amd64

LIB_DEPENDS=	libfontconfig.so:x11-fonts/fontconfig \
		libwayland-client.so:graphics/wayland \
		libxkbcommon.so:x11/libxkbcommon

USES=		cargo gl pkgconfig xorg
USE_GL=		egl gl
USE_XORG=	x11 xcursor xi xrandr
CARGO_BUILD_ARGS=	--workspace
CARGO_TEST_ARGS=		--workspace
CARGO_INSTALL=		no

.include "Makefile.release"

.if defined(WITH_DEBUG)
_TEATIME_PROFILE=	debug
.else
_TEATIME_PROFILE=	release
.endif

do-install:
	${INSTALL_PROGRAM} ${CARGO_TARGET_DIR}/${_TEATIME_PROFILE}/teatime ${STAGEDIR}${PREFIX}/bin
	${INSTALL_PROGRAM} ${CARGO_TARGET_DIR}/${_TEATIME_PROFILE}/teatimed ${STAGEDIR}${PREFIX}/bin
	${MKDIR} ${STAGEDIR}${PREFIX}/share/applications \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/128x128/apps \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps
	${INSTALL_DATA} ${WRKSRC}/packaging/linux/io.teatime.Terminal.desktop \
		${STAGEDIR}${PREFIX}/share/applications
	${INSTALL_DATA} ${WRKSRC}/packaging/linux/io.teatime.Terminal.png \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/128x128/apps
	${INSTALL_DATA} ${WRKSRC}/packaging/linux/io.teatime.Terminal.svg \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps
.for size in 16 22 24 32 48 64 256 512
	${MKDIR} ${STAGEDIR}${PREFIX}/share/icons/hicolor/${size}x${size}/apps
	${INSTALL_DATA} ${WRKSRC}/packaging/linux/icons/${size}x${size}/io.teatime.Terminal.png \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/${size}x${size}/apps
.endfor

.include <bsd.port.mk>
