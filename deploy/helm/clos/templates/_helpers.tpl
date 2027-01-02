{{- define "clos.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "clos.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "clos.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" }}
app.kubernetes.io/name: {{ include "clos.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: clos
{{- with .Values.commonLabels }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{/* selector labels of one component: (dict "ctx" $ "component" "relay") */}}
{{- define "clos.selectorLabels" -}}
app.kubernetes.io/name: {{ include "clos.name" .ctx }}
app.kubernetes.io/instance: {{ .ctx.Release.Name }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}

{{- define "clos.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "clos.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{/* the addresses at which the relays reach each other, separated by commas */}}
{{- define "clos.relayNodes" -}}
{{- $nodes := list -}}
{{- range $i := until (int .Values.relay.replicas) -}}
{{- $nodes = append $nodes (include "clos.relayNode" (dict "ctx" $ "pod" (printf "%s-relay-%d" (include "clos.fullname" $) $i))) -}}
{{- end -}}
{{- join "," $nodes -}}
{{- end -}}

{{/* the address of one: (dict "ctx" $ "pod" "clos-relay-0") */}}
{{- define "clos.relayNode" -}}
{{- printf "%s.%s-relay-nodes.%s.svc.%s:%d" .pod (include "clos.fullname" .ctx) .ctx.Release.Namespace .ctx.Values.relay.cluster.domain (int .ctx.Values.relay.port) -}}
{{- end -}}

{{- define "clos.clusterSecretName" -}}
{{- default (printf "%s-relay-cluster" (include "clos.fullname" .)) .Values.relay.cluster.secretName -}}
{{- end -}}

{{- define "clos.image" -}}
{{- printf "%s:%s" .image.repository (default .ctx.Chart.AppVersion .image.tag) -}}
{{- end -}}
