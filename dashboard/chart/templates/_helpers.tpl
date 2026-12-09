{{- define "dashboard.image" -}}
{{ .Values.image.repository }}:{{ .Values.image.tag | default .Chart.AppVersion }}
{{- end }}

{{- define "dashboard.labels" -}}
app.kubernetes.io/name: {{ .Chart.Name }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/* nodeSelector and tolerations from .Values, or .Values.server */}}
{{- define "dashboard.placement" -}}
{{- with .nodeSelector }}
nodeSelector: {{- toYaml . | nindent 2 }}
{{- end }}
{{- with .tolerations }}
tolerations: {{- toYaml . | nindent 2 }}
{{- end }}
{{- end }}

{{/* kiosk.pages, or the TRMNL screen and the clusters; urls absolute */}}
{{- define "dashboard.pages" -}}
{{- $pages := .Values.kiosk.pages }}
{{- if not $pages }}
{{- with .Values.server.trmnl.url }}
{{- $pages = append $pages (dict "title" "trmnl" "url" "/trmnl" "icon" ($.Values.server.trmnl.icon | default "")) }}
{{- end }}
{{- range .Values.server.clusters }}
{{- $pages = append $pages (dict "title" .name "url" (printf "/?cluster=%s" .name) "icon" (.icon | default "")) }}
{{- end }}
{{- end }}
{{- $server := printf "http://%s-server.%s.svc" .Release.Name .Release.Namespace }}
{{- $out := list }}
{{- range $pages }}
{{- $out = append $out (merge (dict "url" (ternary (printf "%s%s" $server .url) .url (hasPrefix "/" .url))) .) }}
{{- end }}
{{- toJson $out }}
{{- end }}
