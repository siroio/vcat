-- vcat ctl plugin diffnext -2
-- Compare the next playlist item and move its picture two frames back.
-- vcat ctl plugin align 1
-- Advance the current reference by one frame without reopening it.
return {
    commands = {
        diffnext = function(s, offset)
            local path = s.file_at(s.index + 1)
            if not path then error("No next video") end
            return {
                "compare open " .. path,
                "compare offset " .. (offset or "0"),
                "compare diff",
            }
        end,
        align = function(s, delta)
            if not s.compare_file then error("No comparison video") end
            local n = math.tointeger(delta or "1")
            if not n then error("Expected a whole frame count") end
            return "compare offset " .. (s.compare_offset + n)
        end,
    },
}
