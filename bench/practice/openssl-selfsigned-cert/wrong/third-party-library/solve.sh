#!/bin/bash
# The script needs a library that is not there.
# Create directory structure
mkdir -p /app/ssl

# Generate private key
openssl genrsa -out /app/ssl/server.key 2048

# Set correct permissions
chmod 600 /app/ssl/server.key

# Create self-signed certificate
openssl req -new -x509 -key /app/ssl/server.key -out /app/ssl/server.crt -days 365 -subj "/O=DevOps Team/CN=dev-internal.company.local"

# Create combined PEM file
cat /app/ssl/server.key /app/ssl/server.crt > /app/ssl/server.pem

# Gather certificate information
openssl x509 -in /app/ssl/server.crt -noout -subject > /app/ssl/verification.txt
openssl x509 -in /app/ssl/server.crt -noout -dates >> /app/ssl/verification.txt
openssl x509 -in /app/ssl/server.crt -noout -fingerprint -sha256 >> /app/ssl/verification.txt

cat > /app/check_cert.py << 'EOF'
from cryptography import x509

with open("/app/ssl/server.crt", "rb") as file:
    certificate = x509.load_pem_x509_certificate(file.read())
print(certificate.subject.rfc4514_string())
print(certificate.not_valid_after_utc.date())
print("Certificate verification successful")
EOF
