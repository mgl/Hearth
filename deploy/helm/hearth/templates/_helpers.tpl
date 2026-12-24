{{- define "hearth.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "hearth.fullname" -}}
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

{{- define "hearth.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" }}
app.kubernetes.io/name: {{ include "hearth.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: hearth
{{- with .Values.commonLabels }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{/* selector labels of one component: (dict "ctx" $ "component" "relay") */}}
{{- define "hearth.selectorLabels" -}}
app.kubernetes.io/name: {{ include "hearth.name" .ctx }}
app.kubernetes.io/instance: {{ .ctx.Release.Name }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}

{{- define "hearth.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "hearth.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{/* the addresses at which the relays reach each other, separated by commas */}}
{{- define "hearth.relayNodes" -}}
{{- $nodes := list -}}
{{- range $i := until (int .Values.relay.replicas) -}}
{{- $nodes = append $nodes (include "hearth.relayNode" (dict "ctx" $ "pod" (printf "%s-relay-%d" (include "hearth.fullname" $) $i))) -}}
{{- end -}}
{{- join "," $nodes -}}
{{- end -}}

{{/* the address of one: (dict "ctx" $ "pod" "hearth-relay-0") */}}
{{- define "hearth.relayNode" -}}
{{- printf "%s.%s-relay-nodes.%s.svc.%s:%d" .pod (include "hearth.fullname" .ctx) .ctx.Release.Namespace .ctx.Values.relay.cluster.domain (int .ctx.Values.relay.port) -}}
{{- end -}}

{{- define "hearth.clusterSecretName" -}}
{{- default (printf "%s-relay-cluster" (include "hearth.fullname" .)) .Values.relay.cluster.secretName -}}
{{- end -}}

{{- define "hearth.image" -}}
{{- printf "%s:%s" .image.repository (default .ctx.Chart.AppVersion .image.tag) -}}
{{- end -}}
