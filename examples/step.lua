-- Set the distance, direction and optional marker in Settings > Plugins.
return {
    options = { frames = 10, backward = false, marker = "" },
    option_labels = {
        frames = "移動コマ数",
        backward = "逆方向",
        marker = "移動先のマーカー名",
    },
    commands = {
        skip = function(s)
            local n = math.max(1, math.min(1000, s.options.frames))
            if s.options.backward then n = -n end
            local step = "frame-step " .. n
            if s.options.marker ~= "" then
                return { step, "mark " .. s.options.marker }
            end
            return step
        end,
    },
}
