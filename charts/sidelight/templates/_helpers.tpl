{{- define "sidelight.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "sidelight.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := include "sidelight.name" . -}}
{{- if contains $name .Release.Name -}}{{ .Release.Name | trunc 63 | trimSuffix "-" }}{{- else -}}{{ printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}{{- end -}}
{{- end -}}
{{- end -}}

{{- define "sidelight.selectorLabels" -}}
app.kubernetes.io/name: {{ include "sidelight.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "sidelight.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{ include "sidelight.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "sidelight.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}{{ default (include "sidelight.fullname" .) .Values.serviceAccount.name }}{{- else -}}{{ default "default" .Values.serviceAccount.name }}{{- end -}}
{{- end -}}

{{- define "sidelight.pvcName" -}}
{{- default (printf "%s-data" (include "sidelight.fullname" .)) .Values.persistence.existingClaim -}}
{{- end -}}

{{- define "sidelight.image" -}}
{{- if .digest -}}{{ .repository }}@{{ .digest }}{{- else -}}{{ .repository }}:{{ .tag }}{{- end -}}
{{- end -}}

{{/* "true" when web must listen on the primary Pod IP only. That keeps plain
HTTP off a second interface, but kubectl port-forward can't reach it. */}}
{{- define "sidelight.podIPOnly" -}}
{{- if or .Values.tailscale.egress.enabled (hasKey .Values.podAnnotations "k8s.v1.cni.cncf.io/networks") -}}true{{- end -}}
{{- end -}}

{{/* Name of a device's egress Service. Takes a dict of root and device. */}}
{{- define "sidelight.egressName" -}}
{{- $name := printf "%s-%s" (include "sidelight.fullname" .root) .device.name -}}
{{- if not (regexMatch "^[a-z][a-z0-9-]{0,61}[a-z0-9]$" $name) -}}
{{- fail (printf "tailscale.egress.devices: Service name %q must start with a letter and have at most 63 characters. Set fullnameOverride or a shorter device name" $name) -}}
{{- end -}}
{{- $name -}}
{{- end -}}

{{/* Address to Service name, as JSON. */}}
{{- define "sidelight.egressMap" -}}
{{- $map := dict -}}
{{- $names := list -}}
{{- range .Values.tailscale.egress.devices -}}
{{- if or (hasKey $map .address) (has .name $names) -}}
{{- fail (printf "tailscale.egress.devices: %s (%s) is listed twice" .name .address) -}}
{{- end -}}
{{- $names = append $names .name -}}
{{- $_ := set $map .address (include "sidelight.egressName" (dict "root" $ "device" .)) -}}
{{- end -}}
{{- toJson $map -}}
{{- end -}}

{{/* ConfigMap or Secret with the identity provider's CA, or empty. A Bundle is
cluster-wide, so its default name also tells releases and namespaces apart. */}}
{{- define "sidelight.oidcCA" -}}
{{- $tm := .Values.auth.oidc.ca.trustManager -}}
{{- $found := compact (list .Values.auth.oidc.ca.existingConfigMap .Values.auth.oidc.ca.existingSecret) -}}
{{- if $tm.enabled -}}
{{- if not $tm.sources -}}{{- fail "auth.oidc.ca.trustManager.sources: name at least one source" -}}{{- end -}}
{{- $full := include "sidelight.fullname" . -}}
{{- $unique := printf "%s/%s" .Release.Namespace $full | sha256sum | trunc 8 -}}
{{- $found = append $found (default (printf "%s-%s-oidc-ca-%s" .Release.Namespace $full $unique) $tm.name) -}}
{{- end -}}
{{- if gt (len $found) 1 -}}
{{- fail "auth.oidc.ca: choose only one of existingConfigMap, existingSecret and trustManager" -}}
{{- end -}}
{{- join "" $found -}}
{{- end -}}

{{- define "sidelight.webEnv" -}}
- name: SIDELIGHT_WEB_PORT
  value: "8081"
- name: SIDELIGHT_API_UPSTREAM
  value: "127.0.0.1:8080"
{{- if include "sidelight.podIPOnly" . }}
- name: SIDELIGHT_WEB_BIND
  valueFrom:
    fieldRef:
      fieldPath: status.podIP
{{- end }}
{{- end -}}

{{- define "sidelight.apiEnv" -}}
- name: SIDELIGHT_LISTEN
  value: "127.0.0.1:8080"
- name: SIDELIGHT_ALLOW_WEB_SETUP
  value: {{ ternary "1" "0" .Values.devices.allowWebSetup | quote }}
- name: SIDELIGHT_ALLOW_DEVICE_WRITES
  value: {{ ternary "1" "0" .Values.devices.allowWrites | quote }}
- name: SIDELIGHT_ALLOW_NEW_CERTIFICATE
  value: {{ ternary "1" "0" .Values.devices.allowNewCertificate | quote }}
{{- with .Values.devices.primaryAddress }}
- name: SIDELIGHT_DEVICE_ADDRESS
  value: {{ . | quote }}
{{- end }}
- name: SIDELIGHT_FOLLOWED_MAX_APPS
  value: {{ int64 .Values.followedSources.maxApps | quote }}
- name: SIDELIGHT_FOLLOWED_APP_MAX_RELEASES
  value: {{ int64 .Values.followedSources.perApp.maxReleases | quote }}
- name: SIDELIGHT_FOLLOWED_APP_MAX_MB
  value: {{ int64 .Values.followedSources.perApp.maxMB | quote }}
- name: SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES
  value: {{ int64 .Values.followedSources.total.maxReleases | quote }}
- name: SIDELIGHT_FOLLOWED_TOTAL_MAX_MB
  value: {{ int64 .Values.followedSources.total.maxMB | quote }}
{{- if .Values.auth.existingSecret }}
- name: SIDELIGHT_TOKEN_FILE
  value: /run/secrets/auth/token
{{- end }}
{{- with .Values.auth.oidc }}
{{- if .enabled }}
- name: SIDELIGHT_OIDC_ISSUER
  value: {{ .issuer | quote }}
- name: SIDELIGHT_OIDC_CLIENT_ID
  value: {{ .clientId | quote }}
- name: SIDELIGHT_PUBLIC_URL
  value: {{ trimSuffix "/" .publicUrl | quote }}
- name: SIDELIGHT_OIDC_ADMIN_GROUPS
  value: {{ join "," .adminGroups | quote }}
- name: SIDELIGHT_OIDC_USER_GROUPS
  value: {{ join "," .userGroups | quote }}
- name: SIDELIGHT_OIDC_GROUPS_CLAIM
  value: {{ .groupsClaim | quote }}
- name: SIDELIGHT_OIDC_SESSION_HOURS
  value: {{ int64 .sessionHours | quote }}
{{- with .scopes }}
- name: SIDELIGHT_OIDC_SCOPES
  value: {{ join " " . | quote }}
{{- end }}
{{- if .existingSecret }}
- name: SIDELIGHT_OIDC_CLIENT_SECRET_FILE
  value: /run/secrets/oidc/client-secret
{{- end }}
{{- if include "sidelight.oidcCA" $ }}
- name: SIDELIGHT_OIDC_CA_FILE
  value: /run/secrets/oidc-ca/ca.crt
{{- end }}
{{- end }}
{{- end }}
{{- if .Values.staging.enabled }}
- name: SIDELIGHT_STAGING_DIR
  value: /staging
{{- end }}
{{- if .Values.tailscale.egress.enabled }}
- name: SIDELIGHT_NETWORK
  value: external
- name: SIDELIGHT_TAILSCALE_SERVICES
  value: {{ include "sidelight.egressMap" . | quote }}
{{- end }}
{{- with .Values.s3 }}
{{- if .enabled }}
- name: SIDELIGHT_STORAGE
  value: s3
- name: SIDELIGHT_S3_ENDPOINT
  value: {{ .endpoint | quote }}
- name: SIDELIGHT_S3_REGION
  value: {{ .region | quote }}
- name: SIDELIGHT_S3_BUCKET
  value: {{ .bucket | quote }}
- name: SIDELIGHT_S3_PREFIX
  value: {{ .prefix | quote }}
- name: SIDELIGHT_S3_ALLOW_HTTP
  value: {{ .allowHttp | quote }}
- name: SIDELIGHT_S3_ACCESS_KEY_FILE
  value: /run/secrets/s3/access-key
- name: SIDELIGHT_S3_SECRET_KEY_FILE
  value: /run/secrets/s3/secret-key
{{- end }}
{{- end }}
{{- end -}}

{{/* Chart env followed by the user's. A name set twice would be ambiguous, and
server-side apply rejects it. Takes a dict of chart, extra and component. */}}
{{- define "sidelight.env" -}}
{{- $names := list -}}
{{- range fromYamlArray .chart -}}{{- $names = append $names .name -}}{{- end -}}
{{- range .extra -}}
{{- if has .name $names -}}
{{- fail (printf "%s.env: %s is already set by the chart or listed twice. Use its own value instead" $.component .name) -}}
{{- end -}}
{{- $names = append $names .name -}}
{{- end -}}
{{ .chart }}
{{- with .extra }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{/* "true" if a route rule redirects, so it must not have backends. */}}
{{- define "sidelight.redirects" -}}
{{- range .filters -}}{{- if eq .type "RequestRedirect" -}}true{{- end -}}{{- end -}}
{{- end -}}
