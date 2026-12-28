-- Remember a position until the next file is opened.
local mark

return {
    events = {
        open = function() mark = nil end,
    },
    commands = {
        mark = function(state) mark = state.position end,
        jump = function()
            if mark then return string.format("seek %.6f", mark) end
        end,
    },
}
