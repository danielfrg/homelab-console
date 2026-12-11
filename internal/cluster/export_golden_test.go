package cluster

import (
	"context"
	"io"
	"strings"
	"time"

	appsv1 "k8s.io/api/apps/v1"
	corev1 "k8s.io/api/core/v1"
	"k8s.io/apimachinery/pkg/api/resource"
	metav1 "k8s.io/apimachinery/pkg/apis/meta/v1"
	"k8s.io/apimachinery/pkg/apis/meta/v1/unstructured"
	"k8s.io/apimachinery/pkg/runtime"
	"k8s.io/client-go/kubernetes/fake"
)

var GoldenNow = testNow

// GoldenRaw is the fixture plus the shapes a real cluster has that the fixture lacks.
func GoldenRaw() Raw {
	raw := fixture()
	old := testNow.Add(-48 * time.Hour)

	// Apps: a chart source, several sources, no history, an operation that failed, odd fields.
	chart := application("monitoring", "Synced", "Progressing", nil,
		resourceRef{"StatefulSet", "monitoring", "prometheus"}, resourceRef{"Deployment", "monitoring", "grafana"},
		resourceRef{"HTTPRoute", "monitoring", "grafana-http"}, resourceRef{"HTTPRoute", "monitoring", "missing-http"},
		resourceRef{"Service", "monitoring", "grafana"})
	_ = unstructured.SetNestedMap(chart.Object, map[string]any{"repoURL": "https://charts.example.com", "chart": "kube-prometheus-stack", "targetRevision": "61.2.0"}, "spec", "source")
	_ = unstructured.SetNestedField(chart.Object, "monitoring", "spec", "destination", "namespace")
	_ = unstructured.SetNestedSlice(chart.Object, []any{
		map[string]any{"revision": "old111", "deployedAt": "2026-09-01T00:00:00Z"},
		map[string]any{"revision": "", "deployedAt": "2026-10-27T10:00:00+02:00"},
	}, "status", "history")
	_ = unstructured.SetNestedMap(chart.Object, map[string]any{"phase": "Failed", "message": "one or more objects failed to apply", "finishedAt": "not a time"}, "status", "operationState")
	_ = unstructured.SetNestedStringSlice(chart.Object, []string{"quay.io/prometheus/prometheus:v3", "grafana/grafana:12"}, "status", "summary", "images")

	multi := application("multi", "Unknown", "Missing", nil, resourceRef{"Deployment", "default", "x"})
	unstructured.RemoveNestedField(multi.Object, "spec", "source")
	_ = unstructured.SetNestedSlice(multi.Object, []any{
		map[string]any{"repoURL": "https://git.example.com/values.git", "ref": "values"},
		map[string]any{"repoURL": "https://git.example.com/apps.git", "path": "apps/multi"},
	}, "spec", "sources")
	unstructured.RemoveNestedField(multi.Object, "status", "history")
	unstructured.RemoveNestedField(multi.Object, "status", "operationState")
	unstructured.RemoveNestedField(multi.Object, "status", "summary")

	bare := unstructured.Unstructured{Object: map[string]any{
		"apiVersion": "argoproj.io/v1alpha1", "kind": "Application",
		"metadata": map[string]any{"name": "Bare", "namespace": "argocd", "annotations": map[string]any{"homelab-console/restart": " FALSE "}},
		"spec":     map[string]any{"sources": []any{map[string]any{"chart": "second", "targetRevision": "2"}, map[string]any{"path": "p", "repoURL": "r"}}},
	}}
	raw.Applications = append(raw.Applications, chart, multi, bare)

	// Workloads: a stuck rollout, a progressing one, a restarted one, statefulsets, no replicas, no selector.
	stuck := deployment("monitoring", "grafana", 2, 1, 2)
	stuck.Status.Conditions = []appsv1.DeploymentCondition{
		{Type: "Available", Status: corev1.ConditionTrue},
		{Type: "Progressing", Status: corev1.ConditionFalse, Reason: "ProgressDeadlineExceeded"},
	}
	stuck.Spec.Template.Annotations = map[string]string{restartAnnotation: testNow.Add(-3 * time.Hour).Format(time.RFC3339)}
	stuck.Spec.Selector = &metav1.LabelSelector{MatchExpressions: []metav1.LabelSelectorRequirement{
		{Key: "app.kubernetes.io/name", Operator: metav1.LabelSelectorOpIn, Values: []string{"grafana", "grafana-canary"}},
		{Key: "skip", Operator: metav1.LabelSelectorOpDoesNotExist},
	}}
	x1 := deployment("default", "x", 3, 3, 1)
	x1.Generation = 3
	x1.Spec.Strategy.Type = appsv1.RecreateDeploymentStrategyType
	x2 := deployment("other", "x", 1, 1, 1)
	x2.Spec.Replicas = nil
	x2.Spec.Strategy.Type = ""
	x2.Spec.Selector = nil
	x2.Spec.Template.Annotations = map[string]string{restartAnnotation: "yesterday"}
	prometheus := appsv1.StatefulSet{
		ObjectMeta: metav1.ObjectMeta{Namespace: "monitoring", Name: "prometheus", Generation: 4},
		Spec: appsv1.StatefulSetSpec{
			Replicas: ptr(int32(2)),
			Selector: &metav1.LabelSelector{MatchLabels: map[string]string{"app.kubernetes.io/name": "prometheus"}},
			Template: corev1.PodTemplateSpec{ObjectMeta: metav1.ObjectMeta{Annotations: map[string]string{restartAnnotation: testNow.Add(-30 * time.Hour).Format(time.RFC3339)}}},
		},
		Status: appsv1.StatefulSetStatus{ObservedGeneration: 4, Replicas: 2, ReadyReplicas: 2, UpdatedReplicas: 1},
	}
	scaled := deployment("default", "scaled-down", 0, 0, 0)
	raw.Deployments = append(raw.Deployments, stuck, x1, x2, scaled)
	raw.StatefulSets = append(raw.StatefulSets, prometheus)

	// Pods: every problem rule, owners, several containers.
	pending := pod("default", "pending-long", "nothing", testNow.Add(-6*time.Minute))
	pending.Status.Phase = corev1.PodPending
	pending.Status.Conditions = nil
	pending.Status.ContainerStatuses = nil
	pending.Status.StartTime = nil
	pending.Spec.NodeName = ""
	fresh := *pending.DeepCopy()
	fresh.Name = "pending-fresh"
	fresh.CreationTimestamp = metav1.NewTime(testNow.Add(-time.Minute))
	oom := pod("default", "oom-recent", "nothing", old)
	oom.Status.ContainerStatuses[0].RestartCount = 2
	oom.Status.ContainerStatuses[0].LastTerminationState = corev1.ContainerState{Terminated: &corev1.ContainerStateTerminated{Reason: "OOMKilled", ExitCode: 137, FinishedAt: metav1.NewTime(testNow.Add(-2 * time.Hour))}}
	oldOOM := *oom.DeepCopy()
	oldOOM.Name = "oom-old"
	oldOOM.Status.ContainerStatuses[0].LastTerminationState.Terminated.FinishedAt = metav1.NewTime(testNow.Add(-30 * time.Hour))
	restarted := pod("default", "restarted", "nothing", old)
	restarted.Spec.Containers = append(restarted.Spec.Containers, corev1.Container{Name: "sidecar", Image: "ghcr.io/example/sidecar:2"})
	restarted.Status.ContainerStatuses = append(restarted.Status.ContainerStatuses, corev1.ContainerStatus{
		Name: "sidecar", Image: "ghcr.io/example/sidecar:2", RestartCount: 3,
		State:                corev1.ContainerState{Waiting: &corev1.ContainerStateWaiting{Reason: "PodInitializing"}},
		LastTerminationState: corev1.ContainerState{Terminated: &corev1.ContainerStateTerminated{Reason: "Error", ExitCode: 2, FinishedAt: metav1.NewTime(testNow.Add(-time.Hour))}},
	})
	restarted.Status.ContainerStatuses[0].LastTerminationState = corev1.ContainerState{Terminated: &corev1.ContainerStateTerminated{Reason: "Completed", ExitCode: 0, FinishedAt: metav1.NewTime(testNow.Add(-5 * time.Hour))}}
	failed := pod("default", "failed-job", "nothing", testNow.Add(-2*time.Hour))
	failed.Status.Phase = corev1.PodFailed
	failed.Status.Conditions[0].Status = corev1.ConditionFalse
	failed.OwnerReferences = []metav1.OwnerReference{{Kind: "Job", Name: "nightly", APIVersion: "batch/v1"}}
	failed.Labels = map[string]string{"app.kubernetes.io/name": "frigate"}
	notReady := pod("default", "not-ready", "nothing", old)
	notReady.Status.Conditions[0].Status = corev1.ConditionFalse
	notReady.Status.Conditions[0].LastTransitionTime = metav1.NewTime(testNow.Add(-3 * time.Minute))
	notReady.Status.Conditions = append([]corev1.PodCondition{{Type: corev1.PodScheduled, Status: corev1.ConditionTrue}}, notReady.Status.Conditions...)
	justNotReady := *notReady.DeepCopy()
	justNotReady.Name = "not-ready-yet"
	justNotReady.Status.Conditions[1].LastTransitionTime = metav1.NewTime(testNow.Add(-time.Minute))
	pulling := pod("default", "pulling", "nothing", testNow.Add(-time.Minute))
	pulling.Status.Phase = corev1.PodPending
	pulling.Status.ContainerStatuses[0].State = corev1.ContainerState{Waiting: &corev1.ContainerStateWaiting{Reason: "ImagePullBackOff"}}
	grafana := pod("monitoring", "grafana-6d4f-abc", "grafana", testNow.Add(-time.Hour))
	grafana.Labels["pod-template-hash"] = "6d4f"
	grafana.OwnerReferences = []metav1.OwnerReference{{Kind: "ReplicaSet", Name: "grafana-6d4f", APIVersion: "apps/v1"}}
	grafanaOld := pod("monitoring", "grafana-1a2b-xyz", "grafana", testNow.Add(-90*time.Minute))
	skipped := pod("monitoring", "grafana-skip", "grafana", testNow.Add(-time.Hour))
	skipped.Labels["skip"] = "yes"
	prom0 := pod("monitoring", "prometheus-0", "prometheus", old)
	prom0.OwnerReferences = []metav1.OwnerReference{{Kind: "StatefulSet", Name: "prometheus", APIVersion: "apps/v1"}}
	prom1 := pod("monitoring", "prometheus-1", "other-label", testNow.Add(-10*time.Minute))
	prom1.OwnerReferences = []metav1.OwnerReference{{Kind: "StatefulSet", Name: "prometheus", APIVersion: "apps/v1"}}
	daemon := pod("kube-system", "proxy-abc", "coredns", old)
	daemon.OwnerReferences = []metav1.OwnerReference{{Kind: "DaemonSet", Name: "proxy", APIVersion: "apps/v1"}}
	xPod := pod("default", "x-1", "x", testNow.Add(-20*time.Minute))
	noStatus := corev1.Pod{ObjectMeta: metav1.ObjectMeta{Namespace: "default", Name: "bare-pod"}, Spec: corev1.PodSpec{Containers: []corev1.Container{{Name: "a", Image: "img:a"}, {Name: "b", Image: "img:b"}}}}
	raw.Pods = append(raw.Pods, pending, fresh, oom, oldOOM, restarted, failed, notReady, justNotReady, pulling, grafana, grafanaOld, skipped, prom0, prom1, daemon, xPod, noStatus)

	// Nodes: not ready, pressure, a control plane, no role, quantities the kubelet really reports.
	rpi := node("node-03", false)
	rpi.Labels = map[string]string{"node-role.kubernetes.io/control-plane": "true"}
	rpi.Status.Conditions = append(rpi.Status.Conditions,
		corev1.NodeCondition{Type: corev1.NodeMemoryPressure, Status: corev1.ConditionTrue},
		corev1.NodeCondition{Type: corev1.NodeDiskPressure, Status: corev1.ConditionFalse},
		corev1.NodeCondition{Type: corev1.NodePIDPressure, Status: corev1.ConditionTrue},
		corev1.NodeCondition{Type: "NetworkUnavailable", Status: corev1.ConditionTrue})
	rpi.Status.Allocatable = corev1.ResourceList{corev1.ResourceCPU: resource.MustParse("3800m"), corev1.ResourceMemory: resource.MustParse("7928388Ki")}
	both := node("node-04", true)
	both.Labels["node-role.kubernetes.io/control-plane"] = ""
	noMetrics := node("node-05", true)
	noMetrics.Labels = nil
	empty := node("node-06", true)
	empty.Status.Allocatable = nil
	raw.Nodes = append(raw.Nodes, rpi, both, noMetrics, empty)
	raw.NodeUsage["node-03"] = nodeUsage(unstructured.Unstructured{Object: map[string]any{"usage": map[string]any{"cpu": "156340231n", "memory": "3123456Ki"}}})
	raw.NodeUsage["node-04"] = nodeUsage(unstructured.Unstructured{Object: map[string]any{"usage": map[string]any{"cpu": "250m", "memory": "1500M"}}})
	raw.NodeUsage["node-06"] = NodeUsage{CPUMilli: 10, MemoryBytes: 10}

	// Events: the three places a time can be, a normal one, and enough for an app's cap.
	raw.Events = append(raw.Events,
		corev1.Event{ObjectMeta: metav1.ObjectMeta{Namespace: "monitoring", Name: "grafana.1", CreationTimestamp: metav1.NewTime(testNow.Add(-4 * time.Hour))},
			InvolvedObject: corev1.ObjectReference{Kind: "Deployment", Namespace: "monitoring", Name: "grafana"},
			Type:           corev1.EventTypeWarning, Reason: "ProgressDeadlineExceeded", Message: "deadline exceeded", Count: 1},
		corev1.Event{ObjectMeta: metav1.ObjectMeta{Namespace: "monitoring", Name: "grafana-pod.1"},
			InvolvedObject: corev1.ObjectReference{Kind: "Pod", Namespace: "monitoring", Name: "grafana-6d4f-abc"},
			Type:           corev1.EventTypeWarning, Reason: "Unhealthy", Message: "Readiness probe failed", Count: 3,
			EventTime: metav1.NewMicroTime(testNow.Add(-30 * time.Second))},
		corev1.Event{ObjectMeta: metav1.ObjectMeta{Namespace: "monitoring", Name: "rs.1"},
			InvolvedObject: corev1.ObjectReference{Kind: "ReplicaSet", Namespace: "monitoring", Name: "grafana-6d4f"},
			Type:           corev1.EventTypeWarning, Reason: "FailedCreate", Message: "quota", Count: 2,
			LastTimestamp: metav1.NewTime(testNow.Add(-2 * time.Minute)), EventTime: metav1.NewMicroTime(testNow.Add(-time.Hour))},
		corev1.Event{ObjectMeta: metav1.ObjectMeta{Namespace: "other", Name: "x.1"},
			InvolvedObject: corev1.ObjectReference{Kind: "Deployment", Namespace: "other", Name: "x"},
			Type:           corev1.EventTypeWarning, Reason: "Elsewhere", Message: "another namespace", Count: 1,
			LastTimestamp: metav1.NewTime(testNow.Add(-time.Minute))},
		corev1.Event{ObjectMeta: metav1.ObjectMeta{Namespace: "default", Name: "normal.1"},
			InvolvedObject: corev1.ObjectReference{Kind: "Pod", Namespace: "default", Name: "frigate-abc"},
			Type:           corev1.EventTypeNormal, Reason: "Pulled", Message: "pulled", Count: 1},
	)
	for i := 0; i < 25; i++ {
		raw.Events = append(raw.Events, corev1.Event{
			ObjectMeta:     metav1.ObjectMeta{Namespace: "default", Name: "many." + string(rune('a'+i))},
			InvolvedObject: corev1.ObjectReference{Kind: "Pod", Namespace: "default", Name: "sonarr-abc"},
			Type:           corev1.EventTypeWarning, Reason: "BackOff", Message: "again " + string(rune('a'+i)), Count: int32(i),
			LastTimestamp: metav1.NewTime(testNow.Add(-time.Duration(i+2) * time.Minute)),
		})
	}

	raw.Links = append(raw.Links, raw.Links[0])
	raw.Links[1].ID, raw.Links[1].Name, raw.Links[1].URL, raw.Links[1].Aliases = "monitoring/grafana-http", "Grafana", "https://grafana.example.net", nil

	// Neutral names in the recorded files.
	rename := map[string]string{"srv-nuc-01": "node-01", "srv-nuc-02": "node-02"}
	for i := range raw.Nodes {
		if to, ok := rename[raw.Nodes[i].Name]; ok {
			raw.Nodes[i].Name = to
		}
	}
	for i := range raw.Pods {
		if to, ok := rename[raw.Pods[i].Spec.NodeName]; ok {
			raw.Pods[i].Spec.NodeName = to
		}
	}
	for from, to := range rename {
		raw.NodeUsage[to] = raw.NodeUsage[from]
		delete(raw.NodeUsage, from)
	}
	for i := range raw.Applications {
		if repo, _, _ := unstructured.NestedString(raw.Applications[i].Object, "spec", "source", "repoURL"); strings.HasPrefix(repo, "git@") {
			_ = unstructured.SetNestedField(raw.Applications[i].Object, "https://git.example.com/cluster.git", "spec", "source", "repoURL")
		}
	}
	return raw
}

func GoldenQuantities(values []string) map[string]NodeUsage {
	out := map[string]NodeUsage{}
	for _, v := range values {
		out[v] = nodeUsage(unstructured.Unstructured{Object: map[string]any{"usage": map[string]any{"cpu": v, "memory": v}}})
	}
	return out
}

type goldenReader struct {
	raw Raw
	err error
}

func (r *goldenReader) Read(context.Context) (Raw, error) { return r.raw, r.err }

// GoldenConsole is the real console over a fake cluster holding raw, with a fixed clock.
func GoldenConsole(raw Raw, enabled bool, readErr error) *Console {
	objects := []runtime.Object{}
	for i := range raw.Deployments {
		objects = append(objects, &raw.Deployments[i])
	}
	for i := range raw.StatefulSets {
		objects = append(objects, &raw.StatefulSets[i])
	}
	typed := fake.NewSimpleClientset(objects...)
	inv := NewInventory(&goldenReader{raw: raw, err: readErr}, nil)
	inv.now = func() time.Time { return testNow }
	c := NewConsole(inv, typed, enabled, func() time.Time { return testNow })
	c.logStream = func(_ context.Context, namespace, pod string, opts *corev1.PodLogOptions) (io.ReadCloser, error) {
		previous := ""
		if opts.Previous {
			previous = " previous"
		}
		return io.NopCloser(strings.NewReader(namespace + "/" + pod + " " + opts.Container + previous + "\n" + strings.Repeat("line\n", int(*opts.TailLines)))), nil
	}
	return c
}
