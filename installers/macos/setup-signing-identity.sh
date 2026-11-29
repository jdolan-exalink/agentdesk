#!/usr/bin/env bash
# Crea (una sola vez por Mac de compilación) un certificado de firma de código autofirmado y
# estable para AgentDesk, en un llavero propio que se desbloquea sin pedir nada.
#
# Por qué: con la firma ad-hoc (`codesign -s -`) el "requisito designado" de la app es su
# cdhash, que cambia en cada compilación. macOS (TCC) ata los permisos de Grabación de pantalla
# y Accesibilidad a ese requisito, así que cada actualización perdía los permisos aunque el
# interruptor siguiera encendido en Ajustes. Firmando siempre con el MISMO certificado el
# requisito pasa a ser `identifier "com.exalink.agentdesk" and certificate leaf = H"…"`, que no
# cambia entre versiones: los permisos se conservan al actualizar.
#
# No reemplaza a un Developer ID de Apple (Gatekeeper sigue avisando "desarrollador no
# identificado" la primera vez), pero alcanza para que los permisos sobrevivan.
#
# IMPORTANTE: guardá una copia de ~/.agentdesk-signing/ (contiene la clave privada). Si se pierde
# y se genera otro certificado, todos los Mac tendrán que volver a conceder los permisos una vez.
set -euo pipefail

NAME="${AGENTDESK_SIGN_NAME:-AgentDesk Local Code Signing}"
DIR="$HOME/.agentdesk-signing"
KEYCHAIN="$HOME/Library/Keychains/agentdesk-signing.keychain-db"
PASS_FILE="$DIR/keychain-pass"

mkdir -p "$DIR"
chmod 700 "$DIR"

if [ ! -f "$PASS_FILE" ]; then
    # Contraseña aleatoria solo para este llavero de compilación (no es la del usuario).
    LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32 >"$PASS_FILE"
    chmod 600 "$PASS_FILE"
fi
KC_PASS="$(cat "$PASS_FILE")"

if [ ! -f "$KEYCHAIN" ]; then
    security create-keychain -p "$KC_PASS" "$KEYCHAIN"
fi
security unlock-keychain -p "$KC_PASS" "$KEYCHAIN"
# Sin bloqueo automático por inactividad.
security set-keychain-settings "$KEYCHAIN"

if [ ! -f "$DIR/agentdesk-signing.p12" ]; then
    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    cat >"$TMP/openssl.cnf" <<EOF
[ req ]
distinguished_name = dn
x509_extensions = ext
prompt = no
[ dn ]
CN = $NAME
O = Exalink
[ ext ]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
    openssl req -new -x509 -newkey rsa:2048 -nodes -days 3650 \
        -config "$TMP/openssl.cnf" \
        -keyout "$TMP/key.pem" -out "$DIR/agentdesk-signing.cer.pem"
    # -legacy: el importador de `security` no entiende el cifrado por defecto de OpenSSL 3.
    LEGACY=""
    if openssl version | grep -q '^OpenSSL 3'; then LEGACY="-legacy"; fi
    openssl pkcs12 -export $LEGACY \
        -inkey "$TMP/key.pem" -in "$DIR/agentdesk-signing.cer.pem" \
        -name "$NAME" -passout "pass:$KC_PASS" \
        -out "$DIR/agentdesk-signing.p12"
    chmod 600 "$DIR/agentdesk-signing.p12"
fi

if ! security find-certificate -c "$NAME" "$KEYCHAIN" >/dev/null 2>&1; then
    security import "$DIR/agentdesk-signing.p12" -k "$KEYCHAIN" -P "$KC_PASS" \
        -T /usr/bin/codesign -T /usr/bin/security
    # Que codesign use la clave sin mostrar el diálogo de "permitir acceso".
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KC_PASS" "$KEYCHAIN" >/dev/null
fi

# Agregar el llavero a la lista de búsqueda (sin quitar los existentes).
if ! security list-keychains -d user | grep -q "agentdesk-signing.keychain-db"; then
    # shellcheck disable=SC2046
    security list-keychains -d user -s "$KEYCHAIN" $(security list-keychains -d user | sed -e 's/"//g')
fi

HASH="$(security find-certificate -c "$NAME" -Z "$KEYCHAIN" | awk '/SHA-1 hash:/ {print $3; exit}')"
echo "Identidad de firma lista: $NAME"
echo "SHA-1: $HASH"
echo "Llavero: $KEYCHAIN"
echo "Respaldo (guardalo en lugar seguro): $DIR"
