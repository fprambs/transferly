package httpapi

import (
	"encoding/json"
	"io"
	"mime"
	"net/http"

	"github.com/fprambs/transferly/internal/version"
)

// mcpProtocolVersion is the preferred version for Streamable HTTP negotiation.
const mcpProtocolVersion = "2025-11-25"

// mcpRequest is a single client JSON-RPC message.
type mcpRequest struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params"`
}

// mcpResponse carries a result or a protocol error with the original request ID.
type mcpResponse struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id"`
	Result  any             `json:"result,omitempty"`
	Error   *mcpRPCError    `json:"error,omitempty"`
}

// mcpRPCError is a stable JSON-RPC error that never reflects the request.
type mcpRPCError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

// serveMCPMessage handles a single stateless MCP request on an authenticated connection.
func serveMCPMessage(w http.ResponseWriter, r *http.Request, tools mcpTools) {
	if requested := r.Header.Get("MCP-Protocol-Version"); requested != "" && !supportsMCPVersion(requested) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if r.Method == http.MethodGet {
		w.Header().Set("Allow", http.MethodPost)
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	mediaType, _, err := mime.ParseMediaType(r.Header.Get("Content-Type"))
	if err != nil || mediaType != "application/json" {
		w.WriteHeader(http.StatusUnsupportedMediaType)
		return
	}
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10))
	var request mcpRequest
	if err := decoder.Decode(&request); err != nil || decoder.Decode(new(json.RawMessage)) != io.EOF {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if request.JSONRPC != "2.0" || request.Method == "" || !validMCPRequestID(request.ID) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if len(request.ID) == 0 {
		switch request.Method {
		case "notifications/initialized", "notifications/cancelled":
			w.WriteHeader(http.StatusAccepted)
		default:
			w.WriteHeader(http.StatusBadRequest)
		}
		return
	}
	response := mcpResponse{JSONRPC: "2.0", ID: request.ID}
	switch request.Method {
	case "initialize":
		response.Result, response.Error = initializeMCP(request.Params)
	case "ping":
		response.Result = struct{}{}
	case "tools/list":
		response.Result = map[string]any{"tools": tools.catalog()}
	case "tools/call":
		response.Result, response.Error = tools.call(r.Context(), request.Params)
	default:
		response.Error = &mcpRPCError{Code: -32601, Message: "Method not found"}
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(response)
}

// validMCPRequestID accepts absent notification IDs and string or numeric request IDs.
func validMCPRequestID(id json.RawMessage) bool {
	return len(id) == 0 || id[0] == '"' || id[0] == '-' || id[0] >= '0' && id[0] <= '9'
}

// initializeMCP negotiates a supported version and describes the tool capability.
func initializeMCP(raw json.RawMessage) (any, *mcpRPCError) {
	var params struct {
		ProtocolVersion string `json:"protocolVersion"`
	}
	if err := json.Unmarshal(raw, &params); err != nil || params.ProtocolVersion == "" {
		return nil, &mcpRPCError{Code: -32602, Message: "Invalid params"}
	}
	chosen := params.ProtocolVersion
	if !supportsMCPVersion(chosen) {
		chosen = mcpProtocolVersion
	}
	return map[string]any{
		"protocolVersion": chosen,
		"capabilities":    map[string]any{"tools": struct{}{}},
		"serverInfo":      map[string]string{"name": "Transferly", "version": version.Version},
	}, nil
}

// supportsMCPVersion reports which dated Streamable HTTP revisions this endpoint understands.
func supportsMCPVersion(value string) bool {
	return value == mcpProtocolVersion || value == "2025-06-18" || value == "2025-03-26"
}
